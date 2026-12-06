//! Loopback operations/data server with explicit review, overflow and durable tasks.

use axum::{Router, http::header::CONTENT_TYPE, routing::get};
use blitz_mcp::{
    discovery::{RegistryServer, SERVER_CARD_MEDIA_TYPE, ServerCard, ToolCatalog, discover},
    mrtr::{
        ContinuationClaims, ContinuationCodec, ContinuationState, RequestBinding, form_request,
        input_required, validate_responses,
    },
    observability::{SpanContext, TelemetryAttributes, TelemetryLayer, TelemetrySink, Timing},
    protocol::{
        ContinuationToken, Error, ResourceUri, Result, SkillUri, Stable, TaskId, ToolCall,
        from_json, now_ms, to_json,
    },
    resources::{CacheHint, MemoryOverflowStore, OverflowLayer, OverflowPolicy, OverflowStore},
    skills::{Access, Catalog, EmbeddedProvider},
    tasks::{SqliteTaskStore, TaskAction, TaskRegistry, TaskSnapshot},
};
use rmcp::{
    ErrorData, ServerHandler,
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, CancelTaskParams,
        DiscoverResult, GetSkillRequestParams, GetSkillResult, GetTaskParams, GetTaskResult,
        Implementation, InputRequests, ListResourcesResult, ListSkillsResult, ListToolsResult,
        PaginatedRequestParams, ReadResourceDirectoryRequestParams, ReadResourceDirectoryResult,
        ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
        ResourceContents, ServerCapabilities, ServerConfig, TaskStatus, Tool, UpdateTaskParams,
    },
    service::{RequestContext, RoleServer},
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, ready},
    io::Write,
    path::Path,
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tower::{ServiceBuilder, ServiceExt, service_fn};
use uuid::Uuid;

const NAME: &str = "example.test/rust-ops-mrtr-tasks";
const VERSION: &str = "0.1.0";
// One isolated, synthetic workspace. In a hosted service resolve this from
// the authenticated request, NOT from clientInfo or trace metadata.
const PRINCIPAL: &str = "local-demo";
const TELEMETRY_URI: &str = "mem://ops/trace-count";
const ROWS: usize = 128;
const TASK_TTL_MS: u64 = 600_000;

#[derive(Default)]
struct TraceCounter(AtomicU64);

impl TelemetrySink for TraceCounter {
    fn record(&self, _: TelemetryAttributes, _: Timing, parent: Option<&SpanContext>) {
        if parent.is_some_and(|span| span.is_remote() && span.is_valid()) {
            // Only count remote parents, not their identifiers/baggage.
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Clone)]
struct Ops {
    skills: Catalog,
    tools: ToolCatalog,
    snapshots: Arc<Mutex<BTreeSet<String>>>,
    codec: Arc<ContinuationCodec>,
    overflow: Arc<MemoryOverflowStore>,
    tasks: TaskRegistry,
    workers: Arc<Semaphore>,
    traces: Arc<TraceCounter>,
}

fn catalog() -> Result<Catalog> {
    let mut catalog = Catalog::new(60_000, false, true);
    catalog.add(
        EmbeddedProvider::new(
            "ops-review",
            BTreeMap::from([
                (
                    "SKILL.md".into(),
                    include_bytes!("../skills/ops-review/SKILL.md").to_vec(),
                ),
                (
                    "references/reporting.md".into(),
                    include_bytes!("../skills/ops-review/references/reporting.md").to_vec(),
                ),
            ]),
        )?,
        Access::Public,
    )?;
    Ok(catalog)
}

fn tools() -> Result<ToolCatalog> {
    let empty = json!({"type":"object","additionalProperties":false});
    let purge = json!({
        "type":"object",
        "properties":{"snapshotId":{"type":"string","enum":["draft-001","draft-002"]}},
        "required":["snapshotId"],"additionalProperties":false
    });
    let specs = [
        (
            "snapshot_status",
            "List synthetic staging snapshots.",
            &empty,
            true,
            false,
        ),
        (
            "export_report",
            "Export synthetic inspection rows; large results are linked.",
            &empty,
            true,
            false,
        ),
        (
            "purge_snapshot",
            "Remove one synthetic staging snapshot after Form Mode confirmation.",
            &purge,
            false,
            true,
        ),
        (
            "start_report",
            "Create a report task, requiring scope selection.",
            &empty,
            false,
            false,
        ),
    ];
    let tools = specs.into_iter().map(|(name, description, schema, read_only, destructive)| {
        // Input schema only: export_report may also return an overflow summary.
        from_json(json!({
            "name":name,"description":description,"inputSchema":schema,
            "annotations":{"readOnlyHint":read_only,"destructiveHint":destructive,"openWorldHint":false}
        }))
    }).collect::<Result<Vec<Tool>>>()?;
    ToolCatalog::new(tools, 8192)
}

// Offload every SQLite operation, including polls, off the async executor.
async fn database<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> std::result::Result<T, ErrorData> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| ErrorData::internal_error("Storage worker unavailable", None))?
        .map_err(Into::into)
}

fn require_form(context: &RequestContext<RoleServer>) -> Result<()> {
    if context
        .client_capabilities()
        .and_then(|cap| cap.elicitation)
        .is_none_or(|cap| cap.form.is_none())
    {
        return Err(Error::new("missing_client_capability"));
    }
    Ok(())
}

impl Ops {
    fn new(store: SqliteTaskStore) -> Result<Self> {
        let mut key = vec![0; 32];
        getrandom::fill(&mut key).map_err(|_| Error::new("key_generation"))?;
        Ok(Self {
            skills: catalog()?,
            tools: tools()?,
            snapshots: Arc::new(Mutex::new(BTreeSet::from([
                "draft-001".into(),
                "draft-002".into(),
            ]))),
            codec: Arc::new(ContinuationCodec::new(key, 60_000)?),
            overflow: Arc::new(MemoryOverflowStore::new(
                ResourceUri::new("mem://ops/overflow")?,
                64,
                1024 * 1024,
            )?),
            tasks: TaskRegistry::new(Arc::new(store)),
            workers: Arc::new(Semaphore::new(8)),
            traces: Arc::default(),
        })
    }

    fn snapshot_status(&self) -> Result<CallToolResponse> {
        let snapshots = self.snapshots.lock().map_err(|_| Error::new("storage"))?;
        Ok(CallToolResult::structured(json!({"snapshots": *snapshots})).into())
    }

    fn purge(&self, params: &CallToolRequestParams) -> Result<CallToolResponse> {
        let id = params
            .arguments
            .as_ref()
            .and_then(|args| args.get("snapshotId"))
            .and_then(Value::as_str)
            .ok_or(Error::new("invalid_arguments"))?;
        let binding = RequestBinding {
            principal: PRINCIPAL,
            method: "tools/call",
            name: "purge_snapshot",
        };
        let now = now_ms()?;
        if let Some(state) = &params.request_state {
            let original = self
                .codec
                .open(&ContinuationToken::new(state)?, binding, now)?;
            if original.state["arguments"] != json!(params.arguments) {
                return Err(Error::new("binding_mismatch"));
            }
            let requests = from_json(original.state["requests"].clone())?;
            let responses = params
                .input_responses
                .as_ref()
                .ok_or(Error::new("input_mismatch"))?;
            validate_responses(&requests, responses)?;
            let approved = responses["confirm"]["action"] == "accept"
                && responses["confirm"]["content"]["approved"] == true;
            // Only this reviewed mutation touches state. The ID cannot change
            // across rounds; removing an already-absent ID is a no-op on replay.
            let removed = if approved {
                self.snapshots
                    .lock()
                    .map_err(|_| Error::new("storage"))?
                    .remove(id)
            } else {
                false
            };
            return Ok(
                CallToolResult::structured(json!({"approved":approved,"removed":removed})).into(),
            );
        }
        if params.input_responses.is_some() {
            return Err(Error::new("input_mismatch"));
        }
        let requests = BTreeMap::from([(
            "confirm".into(),
            form_request(
                &format!("Remove synthetic staging snapshot {id}?"),
                json!({"type":"object","properties":{"approved":{"type":"boolean"}},"required":["approved"],"additionalProperties":false}),
            )?,
        )]);
        let token = self.codec.seal(&ContinuationState {
            claims: ContinuationClaims {
                principal: binding.principal.into(),
                method: binding.method.into(),
                name: binding.name.into(),
                issued_at_ms: now,
                expires_at_ms: now + 60_000,
            },
            state: json!({"arguments":params.arguments,"requests":requests}),
        })?;
        Ok(input_required(requests, &token)?.into())
    }

    async fn start_report(
        &self,
        context: &RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        require_form(context)?;
        let caps = context
            .client_capabilities()
            .ok_or(Error::new("missing_client_capability"))?;
        let permit = self
            .workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::new("worker_busy"))?;
        let requests = report_inputs()?;
        let id = TaskId::new(Uuid::new_v4().to_string())?;
        let worker_id = id.clone();
        let tasks = self.tasks.clone();
        database(move || {
            let now = now_ms()?;
            let created = tasks.create(
                &caps,
                PRINCIPAL,
                TaskSnapshot::new(id.clone(), now, Some(TASK_TTL_MS), Some(25))?,
                now,
            )?;
            tasks.worker_action(
                PRINCIPAL,
                &id,
                TaskAction::RequestInput(requests),
                now_ms()?,
            )?;
            // The response contains a persisted handle; no detached unbounded
            // workload. The permit stays with this finite synthetic worker.
            drop(tokio::task::spawn_blocking(move || {
                if run_report(&tasks, &worker_id, permit).is_err() {
                    eprintln!("Synthetic report worker could not finish");
                }
            }));
            Ok(created.into())
        })
        .await
    }

    fn resource_list(&self) -> Result<ListResourcesResult> {
        let mut resources = self.skills.list_resources(PRINCIPAL)?.resources;
        resources.push(
            Resource::new(TELEMETRY_URI, "Local remote-parent count")
                .with_mime_type("application/json"),
        );
        Ok(ListResourcesResult::with_all_items(resources)
            .with_ttl_ms(5000)
            .with_cache_scope(CacheScope::Public))
    }

    fn read(&self, uri: &ResourceUri) -> Result<ReadResourceResult> {
        let result = if uri.as_str().starts_with("skill://") {
            self.skills.read(PRINCIPAL, uri)?
        } else if uri.as_str().starts_with("mem://ops/overflow/") {
            self.overflow.read(uri, PRINCIPAL, now_ms()?)?
        } else if uri.as_str() == TELEMETRY_URI {
            ReadResourceResult::new(vec![
                ResourceContents::text(
                    json!({"remoteParents":self.traces.0.load(Ordering::Relaxed)}).to_string(),
                    TELEMETRY_URI,
                )
                .with_mime_type("application/json"),
            ])
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private)
        } else {
            return Err(Error::new("not_found"));
        };
        Ok(result)
    }

    async fn execute(&self, call: ToolCall) -> std::result::Result<CallToolResponse, ErrorData> {
        let params = &call.params;
        let tool = self
            .tools
            .get(params.name.as_ref())
            .ok_or(Error::new("unknown_tool"))?;
        let args = Value::Object(params.arguments.clone().unwrap_or_default());
        if !blitz_mcp::protocol::profile::application_schema(&to_json(&tool.input_schema)?)?
            .is_valid(&args)
        {
            return Err(Error::new("invalid_arguments").into());
        }
        if params.name != "purge_snapshot"
            && (params.request_state.is_some() || params.input_responses.is_some())
        {
            return Err(Error::new("invalid_continuation").into());
        }
        match params.name.as_ref() {
            "snapshot_status" => Ok(self.snapshot_status()?),
            "export_report" => {
                let rows: Vec<_> = (0..ROWS)
                    .map(|row| {
                        json!({
                            "row":row,"status":if row % 8 == 0 {"review"} else {"ok"}
                        })
                    })
                    .collect();
                Ok(CallToolResult::structured(json!({"rows":rows,"synthetic":true})).into())
            }
            "purge_snapshot" => {
                require_form(&call.context)?;
                Ok(self.purge(params)?)
            }
            "start_report" => self.start_report(&call.context).await,
            _ => Err(Error::new("unknown_tool").into()),
        }
    }
}

fn report_inputs() -> Result<InputRequests> {
    Ok(BTreeMap::from([(
        "scope".into(),
        form_request(
            "Choose the synthetic report scope.",
            json!({"type":"object","properties":{"scope":{"type":"string","enum":["summary","exceptions"]}},"required":["scope"],"additionalProperties":false}),
        )?,
    )]))
}

// The SQLite snapshot records outstanding input and result; this local worker
// is deliberately not a durable job queue. A crashed job eventually expires.
fn run_report(tasks: &TaskRegistry, id: &TaskId, _permit: OwnedSemaphorePermit) -> Result<()> {
    for _ in 0..600 {
        let now = now_ms()?;
        let snapshot = tasks.snapshot(PRINCIPAL, id, now)?;
        let lifecycle = snapshot.lifecycle();
        if lifecycle.status.is_terminal() {
            return Ok(());
        }
        if lifecycle.cancel_requested {
            tasks.worker_action(PRINCIPAL, id, TaskAction::CancelAck, now)?;
            return Ok(());
        }
        if lifecycle.status == TaskStatus::Working {
            let response = snapshot
                .responses()
                .and_then(|responses| responses.get("scope"))
                .ok_or(Error::new("input_mismatch"))?;
            let summary = if response["action"] == "accept" {
                let scope = &response["content"]["scope"];
                json!({"generated":true,"scope":scope,"rows":if scope == "exceptions" {ROWS / 8} else {ROWS}})
            } else {
                json!({"generated":false})
            };
            tasks.worker_action(
                PRINCIPAL,
                id,
                TaskAction::Complete(CallToolResult::structured(summary)),
                now_ms()?,
            )?;
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    tasks.worker_action(
        PRINCIPAL,
        id,
        TaskAction::Fail(ErrorData::internal_error(
            "Report input deadline elapsed",
            None,
        )),
        now_ms()?,
    )?;
    Ok(())
}

impl ServerHandler for Ops {
    fn get_info(&self) -> ServerConfig {
        let caps = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_skills_with_directory_read()
            .enable_tasks()
            .build();
        ServerConfig::new(caps).with_server_info(Implementation::new(NAME, VERSION))
    }

    fn discover(
        &self,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = std::result::Result<DiscoverResult, ErrorData>> {
        ready(discover(self.get_info(), 5000, CacheScope::Public).map_err(Into::into))
    }

    fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = std::result::Result<ListToolsResult, ErrorData>> {
        ready(Ok(self.tools.list(60_000, CacheScope::Public)))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.get(name).cloned()
    }

    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        let ops = self.clone();
        let core = service_fn(move |call: ToolCall| {
            let ops = ops.clone();
            async move { ops.execute(call).await }
        });
        ServiceBuilder::new()
            .layer(TelemetryLayer::new(self.traces.clone()))
            .layer(OverflowLayer::new(
                OverflowPolicy::new(512, CacheHint::new(60_000, CacheScope::Private)),
                self.overflow.clone(),
            ))
            .service(core)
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
    ) -> impl Future<Output = std::result::Result<ListResourcesResult, ErrorData>> {
        ready(self.resource_list().map_err(Into::into))
    }

    fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = std::result::Result<ReadResourceResponse, ErrorData>> {
        ready(
            ResourceUri::new(params.uri)
                .and_then(|uri| self.read(&uri))
                .map(Into::into)
                .map_err(Into::into),
        )
    }

    fn list_skills(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = std::result::Result<ListSkillsResult, ErrorData>> {
        ready(self.skills.list(PRINCIPAL).map_err(Into::into))
    }

    fn get_skill(
        &self,
        params: GetSkillRequestParams,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = std::result::Result<GetSkillResult, ErrorData>> {
        ready(
            SkillUri::new(params.uri)
                .and_then(|uri| self.skills.get(PRINCIPAL, &uri))
                .map_err(Into::into),
        )
    }

    fn read_resource_directory(
        &self,
        params: ReadResourceDirectoryRequestParams,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = std::result::Result<ReadResourceDirectoryResult, ErrorData>> {
        ready(
            ResourceUri::new(params.uri)
                .and_then(|uri| self.skills.directory(PRINCIPAL, &uri))
                .map_err(Into::into),
        )
    }

    async fn get_task(
        &self,
        params: GetTaskParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<GetTaskResult, ErrorData> {
        let tasks = self.tasks.clone();
        database(move || tasks.get(PRINCIPAL, &TaskId::new(params.task_id)?, now_ms()?)).await
    }

    async fn update_task(
        &self,
        params: UpdateTaskParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<(), ErrorData> {
        let tasks = self.tasks.clone();
        database(move || {
            tasks.update(
                PRINCIPAL,
                &TaskId::new(params.task_id)?,
                params.input_responses,
                now_ms()?,
            )
        })
        .await
    }

    async fn cancel_task(
        &self,
        params: CancelTaskParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<(), ErrorData> {
        let tasks = self.tasks.clone();
        database(move || tasks.cancel(PRINCIPAL, &TaskId::new(params.task_id)?, now_ms()?)).await
    }
}

async fn run() -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().as_deref().unwrap_or("8080").parse()?;
    let database_path = args.next().unwrap_or_else(|| "ops.sqlite".into());
    if args.next().is_some() {
        return Err("usage: blitz-ops-example [port] [database]".into());
    }
    let store =
        tokio::task::spawn_blocking(move || SqliteTaskStore::open(Path::new(&database_path)))
            .await??;
    let handler = Stable::new(Ops::new(store)?)?;
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_stateless_protocol_metadata_required(true)
        .with_json_response(true)
        .with_sse_retry(None)
        .with_max_request_body_bytes(64 * 1024)
        .enforce_origin_validation();
    let service = StreamableHttpService::<_, LocalSessionManager>::new(
        move || Ok(handler.clone()),
        Arc::default(),
        config,
    );
    let registry = RegistryServer::new(serde_json::from_str(include_str!("../server.json"))?)?;
    let remote = registry.as_json()["remotes"][0]["url"]
        .as_str()
        .ok_or(Error::new("invalid_registry"))?;
    let description = registry.as_json()["description"]
        .as_str()
        .ok_or(Error::new("invalid_registry"))?;
    let card = ServerCard::remote(NAME, VERSION, description, remote)?.emit()?;
    let manifest = registry.emit()?;
    let app = Router::new()
        .route_service("/mcp", service)
        .route(
            "/mcp/server-card",
            get(move || async { ([(CONTENT_TYPE, SERVER_CARD_MEDIA_TYPE)], card) }),
        )
        .route(
            "/server.json",
            get(move || async { ([(CONTENT_TYPE, "application/json")], manifest) }),
        );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("http://{}/mcp", listener.local_addr()?);
    std::io::stdout().flush()?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    if run().await.is_ok() {
        ExitCode::SUCCESS
    } else {
        eprintln!("Operations server could not start or serve");
        ExitCode::FAILURE
    }
}
