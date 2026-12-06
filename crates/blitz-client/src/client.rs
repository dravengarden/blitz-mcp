use crate::{ClientOptions, Result};
use blitz_discovery::{ServerCard, ToolCatalog, validate_discovery};
use blitz_mrtr::{continue_prompt, continue_read, continue_tool, validate_responses};
use blitz_protocol::{
    Error, ResourceUri, SkillUri, TaskId, compact_json, decode_contents, from_json, now_ms,
    profile, request_meta, require_stable_meta, to_json,
};
use blitz_resources::{CacheEntry, CacheHint};
use blitz_skills::{approval_matches, validate_manifest, verify_file};
use rmcp::{
    ClientLifecycleMode, ClientServiceExt,
    model::{
        CallToolRequest, CallToolRequestParams, CallToolResponse, CancelTaskParams,
        CancelTaskRequest, ClientCapabilities, ClientConfig, ClientRequest, DiscoverRequest,
        DiscoverRequestParams, DiscoverResult, GetMeta, GetPromptRequest, GetPromptRequestParams,
        GetPromptResponse, GetSkillRequest, GetSkillRequestParams, GetSkillResult, GetTaskParams,
        GetTaskRequest, GetTaskResult, InputRequests, InputResponses, ListResourceTemplatesRequest,
        ListResourceTemplatesResult, ListResourcesRequest, ListResourcesResult, ListSkillsRequest,
        ListSkillsResult, ListToolsRequest, ListToolsResult, PaginatedRequestParams,
        ProtocolVersion, ReadResourceDirectoryRequest, ReadResourceDirectoryRequestParams,
        ReadResourceDirectoryResult, ReadResourceRequest, ReadResourceRequestParams,
        ReadResourceResponse, ReadResourceResult, Resource, ServerNotification, ServerResult,
        Skill, SubscriptionFilter, UpdateTaskParams, UpdateTaskRequest,
    },
    service::{
        PeerRequestOptions, RoleClient, RunningService, Service, Subscription, SubscriptionEnd,
    },
    transport::IntoTransport,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex},
};

type LocalCache = Arc<Mutex<BTreeMap<String, CacheEntry<Value>>>>;

/// A refreshed skill entry with the result of the content-bound approval check.
pub struct SkillRefresh {
    /// Current verified metadata (file bytes must still be checked lazily).
    pub skill: Skill,
    /// Whether the original approval remains bound to this origin and manifest.
    pub approval_valid: bool,
}

/// A composed SDK client using only the released Discover lifecycle.
pub struct Client<H: Service<RoleClient>> {
    running: RunningService<RoleClient, H>,
    config: ClientConfig,
    options: ClientOptions,
    cache: LocalCache,
}

impl<H: Service<RoleClient>> Client<H> {
    /// Connect using server/discover with exactly one supported revision.
    ///
    /// # Errors
    /// Rejects incompatible peers, invalid metadata or transport failures.
    pub async fn connect<T, E, A>(handler: H, transport: T, options: ClientOptions) -> Result<Self>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        if options.principal.is_empty()
            || options.max_response_bytes == 0
            || options.timeout.is_zero()
        {
            return Err(Error::new("invalid_client_options").into());
        }
        let config = handler.get_info();
        profile::check(
            "core",
            "ClientCapabilities",
            &to_json(&config.capabilities)?,
        )?;
        let running = tokio::time::timeout(
            options.timeout,
            handler.serve_with_lifecycle(
                transport,
                ClientLifecycleMode::Discover {
                    preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                },
            ),
        )
        .await
        .map_err(|_| Error::new("timeout"))??;
        let mut client = Self {
            running,
            config,
            options,
            cache: Arc::new(Mutex::new(BTreeMap::new())),
        };
        if let Err(error) = client.discover().await {
            let _ = client.running.close().await;
            return Err(error);
        }
        Ok(client)
    }

    /// Check a Server Card against this client's configured origin before
    /// connecting, without treating the card as an authentication decision.
    ///
    /// # Errors
    /// Rejects a card that does not advertise this endpoint.
    pub fn check_card(card: &ServerCard, origin: &ResourceUri) -> Result<()> {
        if card.as_json()["remotes"].as_array().is_some_and(|remotes| {
            remotes
                .iter()
                .any(|remote| remote["url"] == origin.as_str())
        }) {
            Ok(())
        } else {
            Err(Error::new("origin_mismatch").into())
        }
    }

    /// Set or clear the trace carrier used for subsequent ordinary RPCs.
    pub fn set_trace(&mut self, trace: Option<blitz_observability::TraceContext>) {
        self.options.trace = trace;
    }

    /// Drop all locally cached responses, e.g. after an authorization or
    /// server-change signal. A new authorization context needs a new client.
    ///
    /// # Errors
    /// Returns a storage error if the cache lock is poisoned.
    pub fn invalidate_cache(&self) -> Result<()> {
        self.cache
            .lock()
            .map_err(|_| Error::new("storage"))?
            .clear();
        Ok(())
    }

    fn peer_supports(
        &self,
        predicate: impl FnOnce(&rmcp::model::ServerCapabilities) -> bool,
    ) -> Result<()> {
        if self
            .running
            .peer_info()
            .is_some_and(|info| predicate(&info.capabilities))
        {
            Ok(())
        } else {
            Err(Error::new("unsupported").into())
        }
    }

    fn task_capability(&self) -> Result<()> {
        if !self.config.capabilities.supports_tasks() {
            return Err(Error::new("missing_client_capability").into());
        }
        self.peer_supports(rmcp::model::ServerCapabilities::supports_tasks)
    }

    async fn send(&self, mut request: ClientRequest) -> Result<ServerResult> {
        let mut meta = request.get_meta().clone();
        meta.extend(request_meta(
            self.config.client_info.clone(),
            self.config.capabilities.clone(),
        ));
        if let Some(trace) = &self.options.trace {
            trace.inject(&mut meta)?;
        }
        require_stable_meta(&meta)?;
        *request.get_meta_mut() = meta.clone();
        let options = PeerRequestOptions::with_timeout(self.options.timeout).with_meta(meta);
        let response = self
            .running
            .send_request_with_option(request, options)
            .await?
            .await_response()
            .await?;
        if compact_json(&to_json(&response)?)?.len() > self.options.max_response_bytes {
            return Err(Error::new("size_limit").into());
        }
        Ok(response)
    }

    fn cached(&self, key: &str) -> Result<Option<Value>> {
        let now = now_ms()?;
        let mut cache = self.cache.lock().map_err(|_| Error::new("storage"))?;
        cache.retain(|_, entry| entry.remaining(now) > 0);
        Ok(cache.get(key).and_then(|entry| {
            let mut response = entry.get(now, &self.options.principal)?.clone();
            response["ttlMs"] = json!(entry.remaining(now));
            Some(response)
        }))
    }

    fn remember(&self, key: String, value: &Value) -> Result<()> {
        if self.options.cache_entries == 0 {
            return Ok(());
        }
        let (Some(ttl), Some(scope)) = (value["ttlMs"].as_u64(), value.get("cacheScope")) else {
            return Ok(());
        };
        if ttl == 0 {
            return Ok(());
        }
        let hint = CacheHint::new(ttl, from_json(scope.clone())?);
        let now = now_ms()?;
        let mut cache = self.cache.lock().map_err(|_| Error::new("storage"))?;
        cache.retain(|_, entry| entry.remaining(now) > 0);
        if cache.len() >= self.options.cache_entries && !cache.contains_key(&key) {
            // Deterministic bounded eviction. No stale result escapes.
            cache.pop_first();
        }
        cache.insert(
            key,
            CacheEntry::new(value.clone(), hint, now, &self.options.principal),
        );
        Ok(())
    }

    async fn cacheable(
        &self,
        request: ClientRequest,
        key: String,
        module: &str,
        definition: &str,
    ) -> Result<Value> {
        if let Some(value) = self.cached(&key)? {
            return Ok(value);
        }
        let response = to_json(&self.send(request).await?)?;
        profile::check(module, definition, &response)?;
        self.remember(key, &response)?;
        Ok(response)
    }

    /// Discover and validate the peer, with SEP-2549 response caching.
    ///
    /// # Errors
    /// Rejects unsupported versions, preview capabilities and RPC errors.
    pub async fn discover(&self) -> Result<DiscoverResult> {
        let value = self
            .cacheable(
                DiscoverRequest::new(DiscoverRequestParams {}).into(),
                "discover".into(),
                "core",
                "DiscoverResult",
            )
            .await?;
        let result: DiscoverResult = from_json(value)?;
        validate_discovery(&result)?;
        Ok(result)
    }

    /// List one tool-catalog page, checking and sorting its schemas.
    ///
    /// # Errors
    /// Rejects invalid schemas, duplicate tools, excess bytes or RPC failure.
    pub async fn list_tools(&self, cursor: Option<String>) -> Result<ListToolsResult> {
        let key = page_key("tools/list", cursor.as_deref());
        let value = self
            .cacheable(
                ListToolsRequest::with_param(page_params(cursor)).into(),
                key,
                "core",
                "ListToolsResult",
            )
            .await?;
        let mut result: ListToolsResult = from_json(value)?;
        let catalog = ToolCatalog::new(result.tools, self.options.schema_budget_bytes)?;
        result.tools = catalog.tools().to_vec();
        Ok(result)
    }

    /// List one resources page.
    ///
    /// # Errors
    /// Rejects invalid results or RPC errors.
    pub async fn list_resources(&self, cursor: Option<String>) -> Result<ListResourcesResult> {
        let key = page_key("resources/list", cursor.as_deref());
        let value = self
            .cacheable(
                ListResourcesRequest::with_param(page_params(cursor)).into(),
                key,
                "core",
                "ListResourcesResult",
            )
            .await?;
        Ok(from_json(value)?)
    }

    /// List one resource-template page.
    ///
    /// # Errors
    /// Rejects invalid results or RPC errors.
    pub async fn list_templates(
        &self,
        cursor: Option<String>,
    ) -> Result<ListResourceTemplatesResult> {
        let key = page_key("resources/templates/list", cursor.as_deref());
        let value = self
            .cacheable(
                ListResourceTemplatesRequest::with_param(page_params(cursor)).into(),
                key,
                "core",
                "ListResourceTemplatesResult",
            )
            .await?;
        Ok(from_json(value)?)
    }

    /// List one negotiated Skills page and validate all manifests.
    ///
    /// # Errors
    /// Rejects an undeclared extension, invalid manifests or RPC errors.
    pub async fn list_skills(&self, cursor: Option<String>) -> Result<ListSkillsResult> {
        self.peer_supports(rmcp::model::ServerCapabilities::supports_skills)?;
        let key = page_key("skills/list", cursor.as_deref());
        let value = self
            .cacheable(
                ListSkillsRequest::with_param(page_params(cursor)).into(),
                key,
                "skills",
                "ListSkillsResult",
            )
            .await?;
        let result: ListSkillsResult = from_json(value)?;
        let mut seen = std::collections::BTreeSet::new();
        for skill in &result.skills {
            validate_manifest(skill)?;
            if !seen.insert(&skill.uri) {
                return Err(Error::new("duplicate_skill").into());
            }
        }
        Ok(result)
    }

    /// Fetch a skill manifest without loading any files.
    ///
    /// # Errors
    /// Rejects invalid/mismatched manifests, unsupported extension or RPC failure.
    pub async fn get_skill(&self, uri: &SkillUri) -> Result<GetSkillResult> {
        self.peer_supports(rmcp::model::ServerCapabilities::supports_skills)?;
        let key = format!("skills/get:{}", uri.as_str());
        let value = self
            .cacheable(
                GetSkillRequest::new(GetSkillRequestParams::new(uri.as_str())).into(),
                key,
                "skills",
                "GetSkillResult",
            )
            .await?;
        let result: GetSkillResult = from_json(value)?;
        validate_manifest(&result.skill)?;
        if result.skill.uri != uri.as_str() {
            return Err(Error::new("uri_mismatch").into());
        }
        Ok(result)
    }

    /// Force manifest refresh and check whether approval remains valid.
    /// This never auto-approves new bytes or changed origins.
    ///
    /// # Errors
    /// Rejects invalid/missing manifests or failed requests.
    pub async fn refresh_skill(
        &self,
        approved_origin: &str,
        approved: &Skill,
    ) -> Result<SkillRefresh> {
        self.invalidate_cache()?;
        let current = self.get_skill(&SkillUri::new(&approved.uri)?).await?.skill;
        Ok(SkillRefresh {
            approval_valid: approval_matches(
                approved_origin,
                approved,
                self.options.origin.as_str(),
                &current,
            ),
            skill: current,
        })
    }

    /// Fetch one listed skill file and release it only after verifying raw
    /// bytes, digest and frontmatter against the held manifest.
    ///
    /// # Errors
    /// Rejects unlisted/dynamic content, mismatched bytes and RPC errors.
    pub async fn verified_skill_file(&self, skill: &Skill, uri: &ResourceUri) -> Result<Vec<u8>> {
        validate_manifest(skill)?;
        match &skill.resources {
            rmcp::model::SkillResources::Files(files)
                if files.iter().any(|file| file.uri == uri.as_str()) => {}
            rmcp::model::SkillResources::Files(_) => return Err(Error::new("unlisted_file").into()),
            _ => return Err(Error::new("not_content_bound").into()),
        }
        let result = self.read_resource(uri).await?;
        if result.contents.len() != 1 {
            return Err(Error::new("invalid_contents").into());
        }
        Ok(verify_file(
            skill,
            uri.as_str(),
            &to_json(&result.contents[0])?,
        )?)
    }

    /// Read direct children using the negotiated optional directory capability.
    ///
    /// # Errors
    /// Rejects undeclared capability, invalid results or RPC errors.
    pub async fn read_directory(&self, uri: &ResourceUri) -> Result<ReadResourceDirectoryResult> {
        self.peer_supports(rmcp::model::ServerCapabilities::supports_directory_read)?;
        let value = self
            .cacheable(
                ReadResourceDirectoryRequest::new(ReadResourceDirectoryRequestParams::new(
                    uri.as_str(),
                ))
                .into(),
                format!("directory:{}", uri.as_str()),
                "skills",
                "ReadResourceDirectoryResult",
            )
            .await?;
        Ok(from_json(value)?)
    }

    /// Execute one resources/read round, preserving MRTR alternate results.
    ///
    /// # Errors
    /// Rejects invalid results, oversized resources or RPC failures.
    pub async fn read_resource_once(
        &self,
        params: ReadResourceRequestParams,
    ) -> Result<ReadResourceResponse> {
        let uri = ResourceUri::new(&params.uri)?;
        let cacheable = params.request_state.is_none() && params.input_responses.is_none();
        let key = format!("resources/read:{}", uri.as_str());
        if cacheable && let Some(value) = self.cached(&key)? {
            return Ok(ReadResourceResponse::Complete(from_json(value)?));
        }
        let response = self.send(ReadResourceRequest::new(params).into()).await?;
        match response {
            ServerResult::ReadResourceResult(result) => {
                let value = to_json(&result)?;
                profile::check("core", "ReadResourceResult", &value)?;
                let mut remaining = self.options.max_response_bytes;
                for contents in &result.contents {
                    let json = to_json(contents)?;
                    if json["uri"] != uri.as_str() {
                        return Err(Error::new("uri_mismatch").into());
                    }
                    let raw = decode_contents(&json, remaining)?;
                    remaining -= raw.len();
                }
                if cacheable {
                    self.remember(key, &value)?;
                }
                Ok(ReadResourceResponse::Complete(result))
            }
            ServerResult::InputRequiredResult(result) => {
                blitz_protocol::validate_input_required(&result, &self.config.capabilities)?;
                Ok(ReadResourceResponse::InputRequired(result))
            }
            _ => Err(Error::new("unexpected_response").into()),
        }
    }

    /// Drive a bounded MRTR resource read with an explicit input callback.
    ///
    /// # Errors
    /// Rejects invalid input, excess rounds or failed resource reads.
    pub async fn read_resource_with_inputs<F, Fut>(
        &self,
        original: ReadResourceRequestParams,
        mut input: F,
    ) -> Result<ReadResourceResult>
    where
        F: FnMut(InputRequests) -> Fut,
        Fut: Future<Output = Result<InputResponses>>,
    {
        let mut params = original.clone();
        for round in 0..=self.options.mrtr_rounds {
            match self.read_resource_once(params).await? {
                ReadResourceResponse::Complete(result) => return Ok(result),
                ReadResourceResponse::InputRequired(required) => {
                    if round == self.options.mrtr_rounds {
                        break;
                    }
                    let responses = input(
                        required
                            .input_requests
                            .clone()
                            .ok_or(Error::new("input_mismatch"))?,
                    )
                    .await?;
                    params = continue_read(&original, &required, responses)?;
                }
                _ => return Err(Error::new("unexpected_response").into()),
            }
        }
        Err(Error::new("round_limit").into())
    }

    /// Execute one prompts/get round, preserving MRTR alternates.
    ///
    /// # Errors
    /// Rejects invalid results or failed requests.
    pub async fn get_prompt_once(
        &self,
        params: GetPromptRequestParams,
    ) -> Result<GetPromptResponse> {
        match self.send(GetPromptRequest::new(params).into()).await? {
            ServerResult::GetPromptResult(result) => {
                profile::check("core", "GetPromptResult", &to_json(&result)?)?;
                Ok(GetPromptResponse::Complete(result))
            }
            ServerResult::InputRequiredResult(result) => {
                blitz_protocol::validate_input_required(&result, &self.config.capabilities)?;
                Ok(GetPromptResponse::InputRequired(result))
            }
            _ => Err(Error::new("unexpected_response").into()),
        }
    }

    /// Drive bounded prompt MRTR using an explicit input callback.
    ///
    /// # Errors
    /// Rejects invalid input, excess rounds or failed prompt requests.
    pub async fn get_prompt_with_inputs<F, Fut>(
        &self,
        original: GetPromptRequestParams,
        mut input: F,
    ) -> Result<rmcp::model::GetPromptResult>
    where
        F: FnMut(InputRequests) -> Fut,
        Fut: Future<Output = Result<InputResponses>>,
    {
        let mut params = original.clone();
        for round in 0..=self.options.mrtr_rounds {
            match self.get_prompt_once(params).await? {
                GetPromptResponse::Complete(result) => return Ok(result),
                GetPromptResponse::InputRequired(required) => {
                    if round == self.options.mrtr_rounds {
                        break;
                    }
                    let responses = input(
                        required
                            .input_requests
                            .clone()
                            .ok_or(Error::new("input_mismatch"))?,
                    )
                    .await?;
                    params = continue_prompt(&original, &required, responses)?;
                }
                _ => return Err(Error::new("unexpected_response").into()),
            }
        }
        Err(Error::new("round_limit").into())
    }

    /// Read a complete resource; use `read_resource_once` for MRTR continuations.
    ///
    /// # Errors
    /// Rejects an alternate result or failed resource read.
    pub async fn read_resource(&self, uri: &ResourceUri) -> Result<ReadResourceResult> {
        match self
            .read_resource_once(ReadResourceRequestParams::new(uri.as_str()))
            .await?
        {
            ReadResourceResponse::Complete(result) => Ok(result),
            _ => Err(Error::new("input_required").into()),
        }
    }

    /// Lazily follow a `resource_link` via the same MCP server. This does not
    /// download arbitrary URLs or switch authorization contexts.
    ///
    /// # Errors
    /// Rejects mismatched byte size, URI or RPC failures.
    pub async fn read_link(&self, link: &Resource) -> Result<ReadResourceResult> {
        let result = self.read_resource(&ResourceUri::new(&link.uri)?).await?;
        if let Some(size) = link.size {
            let actual = result.contents.iter().try_fold(0u64, |sum, contents| {
                Ok::<_, Error>(
                    sum + decode_contents(&to_json(contents)?, self.options.max_response_bytes)?
                        .len() as u64,
                )
            })?;
            if actual != size {
                return Err(Error::new("size_mismatch").into());
            }
        }
        Ok(result)
    }

    /// Execute one tools/call round, retaining complete, MRTR and task results.
    ///
    /// # Errors
    /// Rejects an invalid/unsupported result or RPC failure.
    pub async fn call_tool_once(&self, params: CallToolRequestParams) -> Result<CallToolResponse> {
        let response = self.send(CallToolRequest::new(params).into()).await?;
        match response {
            ServerResult::CallToolResult(result) => {
                profile::check("core", "CallToolResult", &to_json(&result)?)?;
                Ok(CallToolResponse::Complete(result))
            }
            ServerResult::InputRequiredResult(result) => {
                blitz_protocol::validate_input_required(&result, &self.config.capabilities)?;
                Ok(CallToolResponse::InputRequired(result))
            }
            ServerResult::CreateTaskResult(result) => {
                self.task_capability()?;
                profile::check("tasks", "CreateTaskResult", &to_json(&result)?)?;
                TaskId::new(&result.task.task_id)?;
                Ok(CallToolResponse::Task(result))
            }
            _ => Err(Error::new("unexpected_response").into()),
        }
    }

    /// Drive bounded MRTR retries using an explicit caller-owned input
    /// callback. The callback, not the library, decides user responses.
    ///
    /// # Errors
    /// Rejects malformed responses, excess rounds and failed requests.
    pub async fn call_tool_with_inputs<F, Fut>(
        &self,
        original: CallToolRequestParams,
        mut input: F,
    ) -> Result<CallToolResponse>
    where
        F: FnMut(InputRequests) -> Fut,
        Fut: Future<Output = Result<InputResponses>>,
    {
        let mut params = original.clone();
        for round in 0..=self.options.mrtr_rounds {
            let response = self.call_tool_once(params).await?;
            let CallToolResponse::InputRequired(required) = response else {
                return Ok(response);
            };
            if round == self.options.mrtr_rounds {
                break;
            }
            let requests = required
                .input_requests
                .clone()
                .ok_or(Error::new("input_mismatch"))?;
            let responses = input(requests).await?;
            params = continue_tool(&original, &required, responses)?;
        }
        Err(Error::new("round_limit").into())
    }

    /// Poll a negotiated task.
    ///
    /// # Errors
    /// Rejects unsupported tasks, ID mismatch, invalid state or RPC errors.
    pub async fn get_task(&self, id: &TaskId) -> Result<GetTaskResult> {
        self.task_capability()?;
        let response = self
            .send(GetTaskRequest::new(GetTaskParams::new(id.as_str())).into())
            .await?;
        let ServerResult::GetTaskResult(result) = response else {
            return Err(Error::new("unexpected_response").into());
        };
        profile::check("tasks", "GetTaskResult", &to_json(&result)?)?;
        if result.task.task.task_id != id.as_str() {
            return Err(Error::new("uri_mismatch").into());
        }
        Ok(result)
    }

    /// Poll until a task needs input or reaches a terminal state, honoring
    /// the server's suggested polling interval within a caller-owned deadline.
    ///
    /// # Errors
    /// Returns a timeout or any task polling/refusal error.
    pub async fn wait_task(
        &self,
        id: &TaskId,
        max_wait: std::time::Duration,
    ) -> Result<GetTaskResult> {
        tokio::time::timeout(max_wait, async {
            loop {
                let result = self.get_task(id).await?;
                if result.task.status() != rmcp::model::TaskStatus::Working {
                    return Ok(result);
                }
                let delay = result.task.task.poll_interval_ms.unwrap_or(100).max(1);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
        })
        .await
        .map_err(|_| Error::new("timeout"))?
    }

    /// Respond to all inputs of a polled task, validating against the
    /// outstanding form/URL requests before sending the update.
    ///
    /// # Errors
    /// Rejects a non-input-required task, mismatched input or RPC failure.
    pub async fn update_task(&self, task: &GetTaskResult, responses: InputResponses) -> Result<()> {
        self.task_capability()?;
        let rmcp::model::TaskPayload::InputRequired { input_requests } = &task.task.payload else {
            return Err(Error::new("invalid_transition").into());
        };
        validate_responses(input_requests, &responses)?;
        let id = TaskId::new(&task.task.task.task_id)?;
        self.ack(UpdateTaskRequest::new(UpdateTaskParams::new(id.as_str(), responses)).into())
            .await
    }

    /// Signal cooperative cancellation; poll to observe the final state.
    ///
    /// # Errors
    /// Rejects unsupported tasks or RPC errors.
    pub async fn cancel_task(&self, id: &TaskId) -> Result<()> {
        self.task_capability()?;
        self.ack(CancelTaskRequest::new(CancelTaskParams::new(id.as_str())).into())
            .await
    }

    async fn ack(&self, request: ClientRequest) -> Result<()> {
        let response = self.send(request).await?;
        if matches!(response, ServerResult::TaskAckResult(_)) {
            Ok(())
        } else {
            Err(Error::new("unexpected_response").into())
        }
    }

    /// Open a filtered SDK subscription. The SDK correlates notifications
    /// by the acknowledged request ID and handles stream cancellation.
    ///
    /// # Errors
    /// Rejects failed acknowledgements or transport errors.
    pub async fn listen(&self, filter: SubscriptionFilter) -> Result<SubscriptionStream> {
        let subscription = tokio::time::timeout(self.options.timeout, self.running.listen(filter))
            .await
            .map_err(|_| Error::new("timeout"))??;
        Ok(SubscriptionStream {
            subscription,
            cache: Arc::clone(&self.cache),
        })
    }

    /// Client's declared capabilities, fixed for this connection.
    #[must_use]
    pub const fn capabilities(&self) -> &ClientCapabilities {
        &self.config.capabilities
    }

    /// Close the SDK connection and await its cleanup.
    ///
    /// # Errors
    /// Returns an error if the service task could not shut down.
    pub async fn close(self) -> Result<()> {
        self.running
            .cancel()
            .await
            .map_err(|_| Error::new("shutdown"))?;
        Ok(())
    }
}

fn page_params(cursor: Option<String>) -> PaginatedRequestParams {
    let mut params = PaginatedRequestParams::default();
    params.cursor = cursor;
    params
}

fn page_key(method: &str, cursor: Option<&str>) -> String {
    format!("{method}:{}", json!(cursor))
}

/// Consumption wrapper for a single SDK subscription. Changes invalidate
/// the local response cache before the notification is returned.
pub struct SubscriptionStream {
    subscription: Subscription,
    cache: LocalCache,
}

impl SubscriptionStream {
    /// The negotiated filter.
    #[must_use]
    pub fn acknowledged(&self) -> &SubscriptionFilter {
        self.subscription.acknowledged()
    }

    /// Consume the next filtered event and invalidate cached results.
    ///
    /// # Errors
    /// Rejects transport errors or a failed cache invalidation.
    pub async fn next(&mut self) -> Result<Option<ServerNotification>> {
        let result = self.subscription.next().await?;
        if result.is_some() {
            self.cache
                .lock()
                .map_err(|_| Error::new("storage"))?
                .clear();
        }
        Ok(result)
    }

    /// Terminal stream outcome after consumption finishes.
    #[must_use]
    pub fn end(&self) -> Option<&SubscriptionEnd> {
        self.subscription.end()
    }

    /// Cancel the subscription and wait for SDK cancellation handling.
    ///
    /// # Errors
    /// Returns an SDK error if cancellation fails.
    pub async fn cancel(&mut self) -> Result<()> {
        Ok(self.subscription.cancel().await?)
    }
}
