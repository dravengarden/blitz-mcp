//! Thin strict-profile adapters for SDK servers.

use crate::{Error, Result, profile, to_json};
use rmcp::{
    ErrorData, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CancelTaskParams, CancelledNotificationParam,
        ClientCapabilities, CompleteRequestParams, CompleteResult, CustomRequest, CustomResult,
        DiscoverResult, ErrorCode, GetPromptRequestParams, GetPromptResponse,
        GetSkillRequestParams, GetSkillResult, GetTaskParams, GetTaskResult, Implementation,
        InitializeRequestParams, InitializeResult, InitializeResultMethod, InputRequiredResult,
        ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult, ListSkillsResult,
        ListToolsResult, PaginatedRequestParams, PingRequestMethod, ProgressNotificationParam,
        ProtocolVersion, ReadResourceDirectoryRequestParams, ReadResourceDirectoryResult,
        ReadResourceRequestParams, ReadResourceResponse, RequestMetaObject, ServerCapabilities,
        ServerConfig, SubscriptionFilter, Tool, UpdateTaskParams,
    },
    service::{
        NotificationContext, RequestContext, RoleServer, RunningService, SubscriptionContext,
        serve_directly,
    },
    transport::IntoTransport,
};
use std::borrow::Cow;

/// Construct self-contained released request metadata using SDK types.
#[must_use]
pub fn request_meta(info: Implementation, capabilities: ClientCapabilities) -> RequestMetaObject {
    RequestMetaObject::with_client_context(ProtocolVersion::V_2026_07_28, info, capabilities)
}

/// Check request metadata independently of any transport or peer state.
///
/// # Errors
/// Rejects missing or unsupported protocol versions and draft-only fields.
pub fn require_stable_meta(meta: &RequestMetaObject) -> Result<()> {
    let value = to_json(meta)?;
    profile::check("core", "RequestMetaObject", &value)
        .map_err(|_| Error::new("invalid_request_meta"))?;
    validate_client_capabilities(
        &meta
            .client_capabilities()
            .ok_or(Error::new("invalid_request_meta"))?,
    )
}

/// Validate the released client capabilities without advertising deprecated
/// lifecycle features or preview extensions.
///
/// # Errors
/// Rejects invalid, legacy-only or draft-only capabilities.
pub fn validate_client_capabilities(capabilities: &ClientCapabilities) -> Result<()> {
    let value = to_json(capabilities)?;
    profile::check("core", "ClientCapabilities", &value)?;
    if ["roots", "sampling", "experimental"]
        .iter()
        .any(|key| value.get(key).is_some())
    {
        return Err(Error::new("invalid_capabilities"));
    }
    Ok(())
}

/// Validate the released server capabilities, including the Skills/Resources
/// dependency and the absence of legacy-only or draft-only advertisements.
///
/// # Errors
/// Rejects incompatible capability settings.
pub fn validate_server_capabilities(capabilities: &ServerCapabilities) -> Result<()> {
    let value = to_json(capabilities)?;
    profile::check("core", "ServerCapabilities", &value)?;
    if ["logging", "experimental"]
        .iter()
        .any(|key| value.get(key).is_some())
        || (capabilities.supports_skills() && capabilities.resources.is_none())
    {
        return Err(Error::new("invalid_capabilities"));
    }
    Ok(())
}

/// Validate a released MRTR result against the client's advertised elicitation
/// modes. A valid wire shape does not itself confer permission to elicit.
///
/// # Errors
/// Rejects invalid input requests, continuation state or undeclared modes.
pub fn validate_input_required(
    result: &InputRequiredResult,
    client: &ClientCapabilities,
) -> Result<()> {
    profile::check("mrtr", "InputRequiredResult", &to_json(result)?)?;
    crate::ContinuationToken::new(
        result
            .request_state
            .as_deref()
            .ok_or(Error::new("invalid_continuation"))?,
    )?;
    let requests = result
        .input_requests
        .as_ref()
        .ok_or(Error::new("invalid_input"))?;
    for request in requests.values() {
        let wire = to_json(request)?;
        let url = wire["params"]["mode"] == "url";
        if !client.elicitation.as_ref().is_some_and(|cap| {
            if url {
                cap.url.is_some()
            } else {
                cap.form.is_some()
            }
        }) {
            return Err(Error::new("missing_client_capability"));
        }
    }
    Ok(())
}

/// Tool execution input for Tower middleware. The principal is assigned by
/// trusted application authentication, never by reading client metadata.
pub struct ToolCall {
    /// Original SDK tool parameters.
    pub params: CallToolRequestParams,
    /// Request metadata, cancellation and peer handle from the SDK.
    pub context: RequestContext<RoleServer>,
    /// Whole authenticated authorization context.
    pub principal: String,
}

/// Wrap an SDK server handler with stable-only discovery and request checks.
///
/// The wrapper advertises only the released version. Configure HTTP with
/// legacy session mode disabled and per-request metadata required; for
/// bidirectional byte transports use [`serve_stateless`].
#[derive(Clone)]
pub struct Stable<H>(H);

impl<H: ServerHandler> Stable<H> {
    /// Check the advertised stable capability profile and wrap a handler.
    ///
    /// # Errors
    /// Rejects invalid (including draft-only) server capabilities.
    pub fn new(handler: H) -> Result<Self> {
        validate_server_capabilities(&handler.get_info().capabilities)?;
        if !handler
            .supported_protocol_versions()
            .contains(&ProtocolVersion::V_2026_07_28)
        {
            return Err(Error::new("unsupported_version"));
        }
        Ok(Self(handler))
    }

    /// Access the wrapped application handler.
    #[must_use]
    pub const fn inner(&self) -> &H {
        &self.0
    }
}

macro_rules! forward {
    ($method:ident, $params:ty, $output:ty) => {
        async fn $method(
            &self,
            params: $params,
            context: RequestContext<RoleServer>,
        ) -> std::result::Result<$output, ErrorData> {
            require_stable_meta(&context.meta)?;
            self.0.$method(params, context).await
        }
    };
}

impl<H: ServerHandler> ServerHandler for Stable<H> {
    fn get_info(&self) -> ServerConfig {
        self.0
            .get_info()
            .with_protocol_version(ProtocolVersion::V_2026_07_28)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[ProtocolVersion::V_2026_07_28])
    }

    async fn discover(
        &self,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<DiscoverResult, ErrorData> {
        require_stable_meta(&context.meta)?;
        let mut result = self.0.discover(context).await?;
        result.supported_versions = vec![ProtocolVersion::V_2026_07_28];
        validate_server_capabilities(&result.capabilities)?;
        profile::check("core", "DiscoverResult", &to_json(&result)?)?;
        Ok(result)
    }

    fn initialize(
        &self,
        _: InitializeRequestParams,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<InitializeResult, ErrorData>> {
        std::future::ready(Err(ErrorData::method_not_found::<InitializeResultMethod>()))
    }

    fn ping(
        &self,
        _: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<(), ErrorData>> {
        std::future::ready(Err(ErrorData::method_not_found::<PingRequestMethod>()))
    }

    forward!(complete, CompleteRequestParams, CompleteResult);
    forward!(
        list_prompts,
        Option<PaginatedRequestParams>,
        ListPromptsResult
    );
    forward!(
        list_resources,
        Option<PaginatedRequestParams>,
        ListResourcesResult
    );
    forward!(
        list_resource_templates,
        Option<PaginatedRequestParams>,
        ListResourceTemplatesResult
    );
    forward!(list_tools, Option<PaginatedRequestParams>, ListToolsResult);
    forward!(
        list_skills,
        Option<PaginatedRequestParams>,
        ListSkillsResult
    );
    forward!(get_skill, GetSkillRequestParams, GetSkillResult);
    forward!(
        read_resource_directory,
        ReadResourceDirectoryRequestParams,
        ReadResourceDirectoryResult
    );
    forward!(get_task, GetTaskParams, GetTaskResult);
    forward!(update_task, UpdateTaskParams, ());
    forward!(cancel_task, CancelTaskParams, ());

    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        require_stable_meta(&context.meta)?;
        let client = context
            .meta
            .client_capabilities()
            .ok_or(Error::new("invalid_request_meta"))?;
        let response = self.0.call_tool(params, context).await?;
        match &response {
            CallToolResponse::Complete(result) => {
                profile::check("core", "CallToolResult", &to_json(result)?)?;
            }
            CallToolResponse::InputRequired(result) => validate_input_required(result, &client)?,
            CallToolResponse::Task(result) => {
                profile::check("tasks", "CreateTaskResult", &to_json(result)?)?;
            }
            _ => return Err(Error::new("unsupported_result").into()),
        }
        Ok(response)
    }

    async fn get_prompt(
        &self,
        params: GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<GetPromptResponse, ErrorData> {
        require_stable_meta(&context.meta)?;
        let client = context
            .meta
            .client_capabilities()
            .ok_or(Error::new("invalid_request_meta"))?;
        let response = self.0.get_prompt(params, context).await?;
        match &response {
            GetPromptResponse::Complete(result) => {
                profile::check("core", "GetPromptResult", &to_json(result)?)?;
            }
            GetPromptResponse::InputRequired(result) => validate_input_required(result, &client)?,
            _ => return Err(Error::new("unsupported_result").into()),
        }
        Ok(response)
    }

    async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<ReadResourceResponse, ErrorData> {
        require_stable_meta(&context.meta)?;
        let client = context
            .meta
            .client_capabilities()
            .ok_or(Error::new("invalid_request_meta"))?;
        let mut response = self.0.read_resource(params, context).await?;
        match &mut response {
            ReadResourceResponse::Complete(result) => {
                // Missing cache hints are never permission to share/cache.
                result.ttl_ms.get_or_insert(0);
                result
                    .cache_scope
                    .get_or_insert(rmcp::model::CacheScope::Private);
                profile::check("core", "ReadResourceResult", &to_json(result)?)?;
            }
            ReadResourceResponse::InputRequired(result) => {
                validate_input_required(result, &client)?;
            }
            _ => return Err(Error::new("unsupported_result").into()),
        }
        Ok(response)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.0.get_tool(name)
    }

    fn accepted_subscription_filter(
        &self,
        requested: &SubscriptionFilter,
    ) -> Option<SubscriptionFilter> {
        self.0.accepted_subscription_filter(requested)
    }

    async fn listen(&self, context: SubscriptionContext) -> std::result::Result<(), ErrorData> {
        require_stable_meta(&context.request_context().meta)?;
        self.0.listen(context).await
    }

    async fn on_custom_request(
        &self,
        request: CustomRequest,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CustomResult, ErrorData> {
        require_stable_meta(&context.meta)?;
        // A stable handler never dispatches draft methods, even in a build
        // that includes the separately opted-in experimental module.
        if matches!(
            request.method.as_str(),
            "resources/stat"
                | "resources/write"
                | "resources/delete"
                | "initialize"
                | "ping"
                | "logging/setLevel"
                | "resources/subscribe"
                | "resources/unsubscribe"
                | "server/discover"
                | "tools/list"
                | "tools/call"
                | "resources/read"
                | "resources/list"
                | "resources/templates/list"
                | "prompts/get"
                | "prompts/list"
                | "skills/get"
                | "skills/list"
                | "resources/directory/read"
                | "tasks/get"
                | "tasks/update"
                | "tasks/cancel"
                | "subscriptions/listen"
                | "completion/complete"
        ) || request.method.starts_with("files/")
            || request.method.starts_with("events/")
            || request.method.starts_with("interceptors/")
            || request.method.starts_with("variants/")
        {
            return Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                "unsupported method",
                None,
            ));
        }
        self.0.on_custom_request(request, context).await
    }

    async fn on_cancelled(
        &self,
        notification: CancelledNotificationParam,
        context: NotificationContext<RoleServer>,
    ) {
        self.0.on_cancelled(notification, context).await;
    }

    async fn on_progress(
        &self,
        notification: ProgressNotificationParam,
        context: NotificationContext<RoleServer>,
    ) {
        self.0.on_progress(notification, context).await;
    }

    async fn on_custom_notification(
        &self,
        notification: rmcp::model::CustomNotification,
        context: NotificationContext<RoleServer>,
    ) {
        if !notification.method.starts_with("notifications/events/")
            && !notification.method.starts_with("notifications/files/")
            && notification.method != "notifications/initialized"
        {
            self.0.on_custom_notification(notification, context).await;
        }
    }

    async fn on_initialized(&self, _: NotificationContext<RoleServer>) {}
}

/// Serve a strict handler over an SDK transport without any handshake.
///
/// # Errors
/// Rejects incompatible handler capability metadata.
pub fn serve_stateless<H, T, E, A>(
    handler: H,
    transport: T,
) -> Result<RunningService<RoleServer, Stable<H>>>
where
    H: ServerHandler,
    T: IntoTransport<RoleServer, E, A>,
    E: std::error::Error + Send + Sync + 'static,
{
    Ok(serve_directly(Stable::new(handler)?, transport, None))
}
