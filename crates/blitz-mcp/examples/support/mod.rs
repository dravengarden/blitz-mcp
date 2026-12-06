//! Synthetic server used by the interop executable and live integration tests.

use blitz_mcp::{
    discovery::{ToolCatalog, discover},
    mrtr::{
        ContinuationClaims, ContinuationCodec, ContinuationState, RequestBinding, form_request,
        input_required, url_request, validate_responses,
    },
    observability::{TelemetryAttributes, TelemetryLayer, TelemetrySink, Timing},
    protocol::{
        ContinuationToken, Error, ResourceUri, SkillUri, Stable, TaskId, ToolCall, from_json,
        now_ms, to_json,
    },
    resources::{
        CacheHint, MemoryOverflowStore, OverflowLayer, OverflowPolicy, OverflowStore,
        ResourceGuard, ResourceRouter, SubscriptionAudience, SubscriptionEvent, SubscriptionHub,
    },
    skills::{Access, Catalog, EmbeddedProvider},
    tasks::{MemoryTaskStore, TaskAction, TaskRegistry, TaskSnapshot},
    ui::{APP_MIME_TYPE, AppResource, Csp, UI_EXTENSION_ID, Visibility, model_summary},
};
use rmcp::{
    ClientHandler, ErrorData, ServerHandler,
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, CancelTaskParams,
        ClientCapabilities, ClientConfig, ContentBlock, DiscoverResult, GetSkillRequestParams,
        GetSkillResult, GetTaskParams, GetTaskResult, Implementation, InputRequests, JsonObject,
        ListResourceTemplatesResult, ListResourcesResult, ListSkillsResult, ListToolsResult,
        PaginatedRequestParams, ReadResourceDirectoryRequestParams, ReadResourceDirectoryResult,
        ReadResourceRequestParams, ReadResourceResponse, Resource, ResourceContents,
        ResourceTemplate, ServerCapabilities, ServerConfig, SubscriptionFilter, TaskStatus, Tool,
        UpdateTaskParams,
    },
    service::{RequestContext, RoleServer, SubscriptionContext},
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tower::{ServiceBuilder, ServiceExt, service_fn};

pub const PRINCIPAL: &str = "synthetic-tenant";
pub const NOTES_URI: &str = "mem://samples/notes.txt";
pub const DEMO_SKILL_URI: &str = "skill://demo/SKILL.md";
pub const REPORT_URI: &str = "mem://samples/reports/quarterly.txt";
pub const SKILL_URI: &str = "skill://samples/sample-notes/SKILL.md";
const APP_URI: &str = "ui://samples/report.html";

#[derive(Default)]
struct RecordingSink(AtomicU64);

impl TelemetrySink for RecordingSink {
    fn record(
        &self,
        _: TelemetryAttributes,
        _: Timing,
        parent: Option<&blitz_mcp::observability::SpanContext>,
    ) {
        if parent.is_some() {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// An example composed entirely from the independent domain libraries.
#[derive(Clone)]
pub struct Demo {
    catalog: Catalog,
    router: ResourceRouter,
    tools: ToolCatalog,
    overflow: Arc<MemoryOverflowStore>,
    tasks: TaskRegistry,
    codec: Arc<ContinuationCodec>,
    hub: SubscriptionHub,
    app: AppResource,
    sink: Arc<RecordingSink>,
    next_task: Arc<AtomicU64>,
    worker_handles: Arc<tokio::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

fn sample_catalog() -> blitz_mcp::protocol::Result<Catalog> {
    let mut catalog = Catalog::new(5000, false, true);
    let files = BTreeMap::from([
        ("SKILL.md".to_owned(), b"---\nname: sample-notes\ndescription: Summarize sample notes.\n---\n\nSummarize the sample.\n".to_vec()),
        ("references/guide.md".to_owned(), b"Keep the summary short.\n".to_vec()),
        ("assets/sample.bin".to_owned(), vec![0, 1, 2, 255]),
    ]);
    catalog.add(
        EmbeddedProvider::new(
            SKILL_URI
                .strip_prefix("skill://")
                .and_then(|uri| uri.strip_suffix("/SKILL.md"))
                .ok_or(Error::new("invalid_skill"))?,
            files,
        )?,
        Access::Public,
    )?;
    catalog.add(
        EmbeddedProvider::new(
            DEMO_SKILL_URI
                .strip_prefix("skill://")
                .and_then(|uri| uri.strip_suffix("/SKILL.md"))
                .ok_or(Error::new("invalid_skill"))?,
            BTreeMap::from([
                (
                    "SKILL.md".into(),
                    b"---\nname: demo\ndescription: Sample notes\n---\n# Demo\n".to_vec(),
                ),
                ("notes.txt".into(), b"Sample notes".to_vec()),
            ]),
        )?,
        Access::Public,
    )?;
    Ok(catalog)
}

impl Demo {
    /// Construct a standalone synthetic server.
    pub fn new() -> blitz_mcp::protocol::Result<Self> {
        let catalog = sample_catalog()?;
        let hint = CacheHint::new(5000, CacheScope::Public);
        let mut router = ResourceRouter::new(ResourceGuard::new(
            ResourceUri::new("mem://samples")?,
            16 * 1024,
        )?);
        router.add_static(
            Resource::new(REPORT_URI, "Quarterly report").with_mime_type("text/plain"),
            ResourceContents::text("Sample report.", REPORT_URI),
            hint,
        )?;
        router.add_static(
            Resource::new(NOTES_URI, "Notes").with_mime_type("text/plain"),
            ResourceContents::text("Sample notes", NOTES_URI),
            CacheHint::new(1000, CacheScope::Public),
        )?;
        router.add_template(
            ResourceTemplate::new("mem://samples/reports/{file}{?start,limit}", "Report page"),
            |uri, _| {
                let sample = format!("{REPORT_URI}?start=1&limit=2");
                Ok((uri.as_str() == sample).then(|| {
                    BTreeMap::from([
                        ("file".into(), json!("quarterly.txt")),
                        ("start".into(), json!(1)),
                        ("limit".into(), json!(2)),
                    ])
                }))
            },
            move |bindings, _, _| {
                let uri = blitz_mcp::resources::expand_template(
                    "mem://samples/reports/{file}{?start,limit}",
                    bindings,
                )?;
                Ok((ResourceContents::text("Page two.", uri.into_string()), hint))
            },
        )?;
        let app = AppResource::new(
            ResourceUri::new(APP_URI)?,
            "Sample report",
            "<!doctype html><html lang=\"en\"><body><h1>Sample report</h1><p>One record.</p></body></html>",
            &Csp::default(),
            4096,
        )?;
        let mut tools = Vec::new();
        for (name, description) in [
            ("lookup", "Look up a synthetic record."),
            ("summarize", "Summarize synthetic notes."),
            ("echo", "Echo the supplied synthetic text."),
            ("large", "Return a large synthetic report."),
            ("overflow", "Return overflow sample text."),
            ("confirm", "Confirm a synthetic sample."),
            ("start_task", "Create a synthetic task handle."),
            ("ask_form", "Request a synthetic form input."),
            ("ask_url", "Request a synthetic review confirmation."),
            ("background", "Start a synthetic background task."),
            ("background_input", "Start a task that needs a form input."),
            ("notify", "Publish a synthetic resource-change event."),
        ] {
            tools.push(from_json::<Tool>(
                json!({"name":name,"description":description,"inputSchema":{"type":"object"}}),
            )?);
        }
        let ui_tool = from_json(
            json!({"name":"app","description":"Show a synthetic report app.","inputSchema":{"type":"object"}}),
        )?;
        tools.push(app.link_tool(ui_tool, &[Visibility::Model, Visibility::App])?);
        let tools = ToolCatalog::new(tools, 16 * 1024)?;
        let hub = SubscriptionHub::new(
            SubscriptionFilter::builder()
                .resources_list_changed()
                .resource_subscriptions([REPORT_URI, NOTES_URI])
                .build(),
            64,
        )?;
        // Synthetic key used only by the executable/test fixture. Production
        // applications supply a random key from their own configuration.
        let codec = Arc::new(ContinuationCodec::new(vec![0x5a; 32], 60_000)?);
        Ok(Self {
            catalog,
            router,
            tools,
            hub,
            app,
            codec,
            overflow: Arc::new(MemoryOverflowStore::new(
                ResourceUri::new("mem://overflow")?,
                64,
                2 * 1024 * 1024,
            )?),
            tasks: TaskRegistry::new(Arc::new(MemoryTaskStore::new(128))),
            sink: Arc::new(RecordingSink::default()),
            next_task: Arc::new(AtomicU64::new(1)),
            worker_handles: Arc::new(tokio::sync::Mutex::new(Vec::new())),
        })
    }

    fn pending_input(url_mode: bool) -> blitz_mcp::protocol::Result<InputRequests> {
        let request = if url_mode {
            url_request(
                "Review the synthetic sample.",
                "https://example.test/review",
            )?
        } else {
            form_request(
                "Choose a report title.",
                json!({"type":"object","properties":{"title":{"type":"string","minLength":1}},"required":["title"]}),
            )?
        };
        Ok(BTreeMap::from([("choice-1".into(), request)]))
    }

    fn elicitation(
        &self,
        params: &CallToolRequestParams,
        url_mode: bool,
    ) -> blitz_mcp::protocol::Result<CallToolResponse> {
        let now = now_ms()?;
        let binding = RequestBinding {
            principal: PRINCIPAL,
            method: "tools/call",
            name: params.name.as_ref(),
        };
        if let Some(state) = &params.request_state {
            let state = self
                .codec
                .open(&ContinuationToken::new(state)?, binding, now)?;
            if state.state["arguments"] != json!(params.arguments) {
                return Err(Error::new("binding_mismatch"));
            }
            let requests = from_json(state.state["requests"].clone())?;
            let responses = params
                .input_responses
                .as_ref()
                .ok_or(Error::new("input_mismatch"))?;
            validate_responses(&requests, responses)?;
            if params.name == "confirm" {
                return Ok(CallToolResult::structured(json!({"confirmed": responses["choice"]["action"]=="accept" && responses["choice"]["content"]["approved"]==true})).into());
            }
            return Ok(CallToolResult::structured(
                json!({"accepted":responses["choice-1"]["action"]=="accept"}),
            )
            .into());
        }
        let requests = if params.name == "confirm" {
            BTreeMap::from([(
                "choice".into(),
                form_request(
                    "Confirm sample?",
                    json!({"type":"object","properties":{"approved":{"type":"boolean"}},"required":["approved"]}),
                )?,
            )])
        } else {
            Self::pending_input(url_mode)?
        };
        let token = self.codec.seal(&ContinuationState {
            claims: ContinuationClaims {
                principal: PRINCIPAL.into(),
                method: "tools/call".into(),
                name: params.name.to_string(),
                issued_at_ms: now,
                expires_at_ms: now + 30_000,
            },
            state: json!({"requests":requests,"arguments":params.arguments}),
        })?;
        Ok(input_required(requests, &token)?.into())
    }

    fn create_sample_task(
        &self,
        context: &RequestContext<RoleServer>,
    ) -> blitz_mcp::protocol::Result<CallToolResponse> {
        let id = TaskId::new(format!(
            "sample-task-{}",
            self.next_task.fetch_add(1, Ordering::Relaxed)
        ))?;
        let now = now_ms()?;
        let caps = context
            .client_capabilities()
            .ok_or(Error::new("missing_client_capability"))?;
        Ok(self
            .tasks
            .create(
                &caps,
                PRINCIPAL,
                TaskSnapshot::new(id, now, Some(60_000), Some(1000))?,
                now,
            )?
            .into())
    }

    async fn start_task(
        &self,
        context: &RequestContext<RoleServer>,
        needs_input: bool,
    ) -> blitz_mcp::protocol::Result<CallToolResponse> {
        let id = TaskId::new(format!(
            "sample-task-{}",
            self.next_task.fetch_add(1, Ordering::Relaxed)
        ))?;
        let now = now_ms()?;
        let caps = context
            .client_capabilities()
            .ok_or(Error::new("missing_client_capability"))?;
        let result = self.tasks.create(
            &caps,
            PRINCIPAL,
            TaskSnapshot::new(id.clone(), now, Some(60_000), Some(20))?,
            now,
        )?;
        if needs_input {
            self.tasks.worker_action(
                PRINCIPAL,
                &id,
                TaskAction::RequestInput(Self::pending_input(false)?),
                now_ms()?,
            )?;
        }
        let registry = self.tasks.clone();
        let worker = tokio::spawn(async move {
            for _ in 0..100 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let Ok(now) = now_ms() else {
                    return;
                };
                let Ok(task) = registry.snapshot(PRINCIPAL, &id, now) else {
                    return;
                };
                if task.lifecycle().status.is_terminal() {
                    return;
                }
                if task.lifecycle().cancel_requested {
                    let _ = registry.worker_action(PRINCIPAL, &id, TaskAction::CancelAck, now);
                    return;
                }
                if task.lifecycle().status == TaskStatus::Working {
                    let _ = registry.worker_action(
                        PRINCIPAL,
                        &id,
                        TaskAction::Complete(CallToolResult::structured(json!({"count":1}))),
                        now,
                    );
                    return;
                }
            }
            if let Ok(now) = now_ms() {
                let _ = registry.worker_action(
                    PRINCIPAL,
                    &id,
                    TaskAction::Fail(ErrorData::internal_error("synthetic timeout", None)),
                    now,
                );
            }
        });
        self.worker_handles.lock().await.push(worker);
        Ok(result.into())
    }

    async fn execute(&self, call: ToolCall) -> std::result::Result<CallToolResponse, ErrorData> {
        let params = &call.params;
        match params.name.as_ref() {
            "lookup" => Ok(CallToolResult::structured(json!({"found":true,"id":"sample"})).into()),
            "summarize" => {
                Ok(CallToolResult::structured(json!({"summary":"Sample report","count":1})).into())
            }
            "echo" => {
                let text = params
                    .arguments
                    .as_ref()
                    .and_then(|args| args.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("hello");
                Ok(CallToolResult::structured(json!({"text":text})).into())
            }
            "overflow" => Ok(CallToolResult::structured(
                json!({"text":"Sample report. ".repeat(256)}),
            )
            .into()),
            "start_task" => Ok(self.create_sample_task(&call.context)?),
            "large" => Ok(CallToolResult::success(vec![ContentBlock::text(
                "Sample report line. ".repeat(100),
            )])
            .into()),
            "ask_form" | "ask_url" | "confirm" => {
                let elicitation = call
                    .context
                    .client_capabilities()
                    .and_then(|cap| cap.elicitation);
                let url_mode = params.name == "ask_url";
                if !elicitation.is_some_and(|cap| {
                    if url_mode {
                        cap.url.is_some()
                    } else {
                        cap.form.is_some()
                    }
                }) {
                    return Err(ErrorData::invalid_params(
                        "missing elicitation capability",
                        None,
                    ));
                }
                Ok(self.elicitation(params, url_mode)?)
            }
            "background" | "background_input" => Ok(self
                .start_task(&call.context, params.name == "background_input")
                .await?),
            "app" => Ok(model_summary(
                self.tools.get("app").ok_or(Error::new("not_found"))?,
                &self.app,
                "One sample record.",
                json!({"count":1}),
                128,
            )?
            .into()),
            "notify" => {
                let count = self.hub.publish(
                    SubscriptionEvent::ResourceUpdated {
                        uri: ResourceUri::new(REPORT_URI)?,
                    },
                    SubscriptionAudience::Public,
                );
                Ok(CallToolResult::structured(json!({"receivers":count})).into())
            }
            _ => Err(ErrorData::new(
                rmcp::model::ErrorCode::METHOD_NOT_FOUND,
                "unknown sample tool",
                None,
            )),
        }
    }

    /// Wait for the synthetic worker tasks before test/example shutdown.
    pub async fn wait_workers(&self) {
        let handles = std::mem::take(&mut *self.worker_handles.lock().await);
        for handle in handles {
            let _ = handle.await;
        }
    }

    /// Count telemetry observations that received a valid remote parent.
    pub fn traced_calls(&self) -> u64 {
        self.sink.0.load(Ordering::Relaxed)
    }
}

impl ServerHandler for Demo {
    fn get_info(&self) -> ServerConfig {
        let mut cap = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_resources_list_changed()
            .enable_resources_subscribe()
            .enable_skills_with_directory_read()
            .enable_tasks()
            .build();
        cap.extensions.get_or_insert_default().insert(
            UI_EXTENSION_ID.into(),
            JsonObject::from_iter([("mimeTypes".into(), json!([APP_MIME_TYPE]))]),
        );
        ServerConfig::new(cap).with_server_info(Implementation::new("blitz-rust-interop", "2.0.0"))
    }

    fn discover(
        &self,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<DiscoverResult, ErrorData>> {
        std::future::ready(discover(self.get_info(), 5000, CacheScope::Public).map_err(Into::into))
    }

    fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ListToolsResult, ErrorData>> {
        std::future::ready(Ok(self.tools.list(5000, CacheScope::Public)))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.get(name).cloned()
    }

    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        let demo = self.clone();
        let core = service_fn(move |call: ToolCall| {
            let demo = demo.clone();
            async move { demo.execute(call).await }
        });
        let service = ServiceBuilder::new()
            .layer(TelemetryLayer::new(self.sink.clone()))
            .layer(OverflowLayer::new(
                OverflowPolicy::new(512, CacheHint::new(10_000, CacheScope::Private)),
                self.overflow.clone(),
            ))
            .service(core);
        service
            .oneshot(ToolCall {
                params,
                context,
                principal: PRINCIPAL.into(),
            })
            .await
    }

    fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ListResourcesResult, ErrorData>>
    {
        std::future::ready(
            self.catalog
                .list_resources(PRINCIPAL)
                .map(|skills| {
                    let mut resources = self
                        .router
                        .list(CacheHint::new(5000, CacheScope::Public))
                        .resources;
                    resources.extend(skills.resources);
                    resources.push(self.app.descriptor().clone());
                    resources.sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
                    ListResourcesResult::with_all_items(resources)
                        .with_ttl_ms(5000)
                        .with_cache_scope(CacheScope::Public)
                })
                .map_err(Into::into),
        )
    }

    fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ListResourceTemplatesResult, ErrorData>>
    {
        std::future::ready(Ok(self
            .router
            .list_templates(CacheHint::new(5000, CacheScope::Public))))
    }

    fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ReadResourceResponse, ErrorData>>
    {
        std::future::ready(
            ResourceUri::new(params.uri)
                .and_then(|uri| {
                    if uri.as_str().starts_with("skill://") {
                        self.catalog.read(PRINCIPAL, &uri)
                    } else if uri.as_str().starts_with("mem://overflow/") {
                        self.overflow.read(&uri, PRINCIPAL, now_ms()?)
                    } else if uri.as_str() == self.app.descriptor().uri {
                        Ok(self.app.read(5000, CacheScope::Public))
                    } else {
                        self.router.read(&uri, PRINCIPAL)
                    }
                })
                .map(Into::into)
                .map_err(Into::into),
        )
    }

    fn list_skills(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ListSkillsResult, ErrorData>> {
        std::future::ready(self.catalog.list(PRINCIPAL).map_err(Into::into))
    }

    fn get_skill(
        &self,
        params: GetSkillRequestParams,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<GetSkillResult, ErrorData>> {
        std::future::ready(
            SkillUri::new(params.uri)
                .and_then(|uri| self.catalog.get(PRINCIPAL, &uri))
                .map_err(Into::into),
        )
    }

    fn read_resource_directory(
        &self,
        params: ReadResourceDirectoryRequestParams,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ReadResourceDirectoryResult, ErrorData>>
    {
        std::future::ready(
            ResourceUri::new(params.uri)
                .and_then(|uri| self.catalog.directory(PRINCIPAL, &uri))
                .map_err(Into::into),
        )
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        Some(self.hub.accepted(requested))
    }

    async fn listen(&self, context: SubscriptionContext) -> std::result::Result<(), ErrorData> {
        self.hub.listen(context, PRINCIPAL).await
    }

    fn get_task(
        &self,
        params: GetTaskParams,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<GetTaskResult, ErrorData>> {
        std::future::ready(
            TaskId::new(params.task_id)
                .and_then(|id| self.tasks.get(PRINCIPAL, &id, now_ms()?))
                .map_err(Into::into),
        )
    }

    fn update_task(
        &self,
        params: UpdateTaskParams,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<(), ErrorData>> {
        std::future::ready(
            TaskId::new(params.task_id)
                .and_then(|id| {
                    self.tasks
                        .update(PRINCIPAL, &id, params.input_responses, now_ms()?)
                })
                .map_err(Into::into),
        )
    }

    fn cancel_task(
        &self,
        params: CancelTaskParams,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<(), ErrorData>> {
        std::future::ready(
            TaskId::new(params.task_id)
                .and_then(|id| self.tasks.cancel(PRINCIPAL, &id, now_ms()?))
                .map_err(Into::into),
        )
    }
}

/// Sample client capabilities; input is always supplied explicitly by the
/// interop caller or a deterministic test callback.
pub struct DemoClient;

impl ClientHandler for DemoClient {
    fn get_info(&self) -> ClientConfig {
        let capabilities: ClientCapabilities = from_json(json!({
            "extensions":{"io.modelcontextprotocol/tasks":{},"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/ui":{"mimeTypes":[APP_MIME_TYPE]}},
            "elicitation":{"form":{},"url":{}}
        })).expect("synthetic capabilities");
        ClientConfig::new(
            capabilities,
            Implementation::new("blitz-rust-interop-client", "2.0.0"),
        )
    }
}

/// Strict stateless SDK HTTP service; session handling is disabled.
pub fn http_service(
    demo: Demo,
    config: StreamableHttpServerConfig,
) -> blitz_mcp::protocol::Result<StreamableHttpService<Stable<Demo>, LocalSessionManager>> {
    let handler = Stable::new(demo)?;
    let config = config
        .with_legacy_session_mode(false)
        .with_stateless_protocol_metadata_required(true)
        .with_json_response(true)
        .with_sse_retry(None)
        .enforce_origin_validation();
    Ok(StreamableHttpService::new(
        move || Ok(handler.clone()),
        Arc::default(),
        config,
    ))
}

// Keep common fixture serialization available to both the example and tests.
pub fn response_value(response: CallToolResponse) -> blitz_mcp::protocol::Result<Value> {
    to_json(&rmcp::model::ServerResult::from(response))
}
