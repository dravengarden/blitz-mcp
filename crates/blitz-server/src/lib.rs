//! Blitz MCP server: complete read, single-action write, composed staged-write,
//! receipt resolution, direct shortcut tools, and dual-era MCP JSON-RPC
//! surface over `rmcp` or embedded inside any host transport via [`BlitzService`]
//! (or the backwards-compatible [`ReadService`]).
//!
//! Supported MCP surfaces:
//! - `status` (plus optional host status extensions)
//! - `read` (revisioned manifest help or sandboxed read-only TS/JS program)
//! - `execute` (single-action idempotent execution OR sandboxed composed
//!   staged-write transaction with taint-on-refusal & atomic commit)
//! - `receipt` (pure read-only operation receipt resolution)
//! - Optional manifest-declared direct shortcut tools (e.g. `memory_search`,
//!   `memory_get`, `memory_put`, `memory_forget`)
//! - Optional SDK resource (`<server>://sdk/v1`) generated from the manifest
//! - Both MCP protocol eras (`2026-07-28` stateless + `server/discover`, and
//!   legacy `2025-11-25`..`2024-11-05` with `initialize`).

#![forbid(unsafe_code)]

pub mod jsonrpc;
pub mod validate;

use std::collections::BTreeMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
#[cfg(feature = "sandbox")]
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use blitz_core::budget::RunBudget;
pub use blitz_core::dispatch::{
    CallContext, Capacity, Format, Grant, Handler, HandlerError, Outcome, Output, Refusal,
    RunLimits, Scope, Settlement, WriteSession, sanitize_handler_code,
};
use blitz_core::ingress::{Canon, Raw, parse as parse_raw_json, to_json};
pub use blitz_core::writes::{
    ClaimResult, ExecuteOutcome, MemoryReceiptStore, OperationId, ReceiptRecord, ReceiptStatus,
    ReceiptStore, WriteError, operation_fingerprint, validate_domain,
};
use blitz_manifest::{Kind, Manifest, Operation};
#[cfg(feature = "sandbox")]
use blitz_sandbox::pool::RuntimePool;
#[cfg(feature = "sandbox")]
use blitz_sandbox::runtime::Runtime;
use serde_json::{Map, Value, json};

use crate::validate::{raw_to_json, validate_operation_output, validate_parsed_input};

#[cfg(feature = "rmcp")]
use rmcp::ServerHandler;
#[cfg(feature = "rmcp")]
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ErrorData, ListResourcesResult,
    ListToolsResult, PaginatedRequestParams, ProtocolVersion, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, ServerCapabilities,
    ServerConfig, Tool,
};
#[cfg(feature = "rmcp")]
use rmcp::service::{RequestContext, RoleServer};

const STATUS_TOOL: &str = include_str!("../spec/status.json");
const READ_TOOL: &str = include_str!("../spec/read.json");
const EXECUTE_TOOL: &str = include_str!("../spec/execute.json");
const RECEIPT_TOOL: &str = include_str!("../spec/receipt.json");
const ERRORS: &str = include_str!("../spec/errors.json");
const MAX_PROGRAM: usize = 32 * 1024;
const MAX_HELP_TOPIC: usize = 131;

/// The read profile's resident tool definitions as raw JSON values, in a fixed
/// order (prompt-cache stability).
pub fn resident_tools_json() -> Vec<Value> {
    [STATUS_TOOL, READ_TOOL]
        .iter()
        .map(|t| serde_json::from_str(t).expect("spec tool definitions parse"))
        .collect()
}

/// The read profile's resident tool definitions as `rmcp` tools, in a fixed order.
#[cfg(feature = "rmcp")]
pub fn resident_tools() -> Vec<Tool> {
    [STATUS_TOOL, READ_TOOL]
        .iter()
        .map(|t| serde_json::from_str(t).expect("spec tool definitions parse"))
        .collect()
}

/// Public error payload: stable code, retryability and the fixed catalog hint.
pub fn error_payload(code: &str, path: Option<&str>) -> Value {
    let catalog: Value = serde_json::from_str(ERRORS).expect("errors.json parses");
    let entry = catalog["codes"]
        .as_array()
        .and_then(|c| c.iter().find(|e| e["code"] == code));
    let mut error = json!({
        "code": code,
        "retryable": entry.and_then(|e| e["retryable"].as_bool()).unwrap_or(false),
    });
    if let Some(hint) = entry.and_then(|e| e["hint"].as_str()) {
        error["hint"] = json!(hint);
    }
    if let Some(p) = path {
        error["hint"] = json!(
            format!("{} Field: {p}", error["hint"].as_str().unwrap_or(""))
                .trim()
                .to_owned()
        );
    }
    json!({ "error": error })
}

fn write_error_from_code(code: &str) -> WriteError {
    let catalog: Value = serde_json::from_str(ERRORS).expect("errors.json parses");
    let entry = catalog["codes"]
        .as_array()
        .and_then(|c| c.iter().find(|e| e["code"] == code));
    WriteError {
        code: code.to_owned(),
        retryable: entry
            .and_then(|e| e["retryable"].as_bool())
            .unwrap_or(false),
        retry_after_ms: None,
        hint: entry.and_then(|e| e["hint"].as_str()).map(str::to_owned),
    }
}

/// Source of the session's current authenticated grant.
pub trait GrantProvider: Send + Sync {
    fn current(&self) -> Grant;
}

impl GrantProvider for Grant {
    fn current(&self) -> Grant {
        self.clone()
    }
}

/// Executes one validated single-action write (`execute({ action, arguments, operation })`
/// or a manifest-declared direct action tool).
pub trait ActionExecutor: Send + Sync {
    /// Fresh target authorization under `grant`, called before receipt claim,
    /// replay, confirmation, or execution. The returned scope is intersected
    /// with `grant.scopes`; an empty intersection refuses with
    /// `permission_denied`.
    fn authorize(
        &self,
        _action: &str,
        _arguments: &Canon,
        grant: &Grant,
        _deadline: Instant,
    ) -> Result<Scope, Refusal> {
        if grant.scopes.is_empty() {
            Err(Refusal::PermissionDenied)
        } else {
            Ok(Scope {
                scopes: grant.scopes.clone(),
            })
        }
    }

    /// Confirmation gate for actions declaring `requires_confirmation: true`.
    /// Fail-closed by default so confirmation-gated actions cannot mutate
    /// without explicit target confirmation.
    fn confirm(
        &self,
        _action: &str,
        _arguments: &Canon,
        _grant: &Grant,
        _deadline: Instant,
    ) -> Result<(), WriteError> {
        Err(write_error_from_code("confirmation_required"))
    }

    fn execute(
        &self,
        action: &str,
        arguments: &Canon,
        operation: Option<&OperationId>,
        grant: &Grant,
        deadline: Instant,
    ) -> ExecuteOutcome;
}

/// Optional authorization hook checked before disclosing any receipt via
/// `receipt`. Fail-closed: if `grant.scopes` is empty or this hook returns
/// `Err`, no stored receipt value is disclosed.
pub type ReceiptAuthorizer =
    Arc<dyn Fn(&Grant, &OperationId, Option<&str>) -> Result<(), Refusal> + Send + Sync>;

/// Opens a transactional [`WriteSession`] for one composed staged-write program
/// (`execute({ program, operation })`).
pub trait WriteSessionFactory: Send + Sync {
    fn open(
        &self,
        grant: &Grant,
        operation: &OperationId,
        fingerprint: &str,
    ) -> Result<Box<dyn WriteSession>, WriteError>;
}

/// Resolves an uncertain operation receipt without executing side effects.
pub trait ReceiptResolver: Send + Sync {
    fn resolve(
        &self,
        grant: &Grant,
        operation: &OperationId,
        domain: Option<&str>,
    ) -> ReceiptRecord;
}

struct StoreReceiptResolver(Arc<dyn ReceiptStore>);

impl ReceiptResolver for StoreReceiptResolver {
    fn resolve(
        &self,
        grant: &Grant,
        operation: &OperationId,
        domain: Option<&str>,
    ) -> ReceiptRecord {
        if grant.scopes.is_empty() {
            return ReceiptRecord::unknown(operation, domain);
        }
        match self.0.get(&grant.session, domain, operation) {
            Ok(Some(rec)) => rec,
            Ok(None) | Err(_) => ReceiptRecord::unknown(operation, domain),
        }
    }
}

/// Hook allowing hosts to attach domain-specific fields to `status` responses
/// while preserving the canonical Blitz status fields.
pub type StatusExtender = Arc<dyn Fn(&Grant) -> Map<String, Value> + Send + Sync>;

/// Opinionated surface presets for [`BlitzServiceBuilder::with_preset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfacePreset {
    /// Direct manifest tools only, zero sandbox requirement.
    DirectOnly,
    /// Direct hot shortcuts alongside sandboxed CodeAct `read` / `execute`.
    Hybrid,
    /// Lean CodeAct surface (`read` + optional `execute`/`receipt`/`status`),
    /// no direct shortcut tools.
    CodeAct,
}

/// Configuration validation errors returned by [`BlitzServiceBuilder::try_build`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// A manifest `direct_tool` name collides with a reserved resident tool name.
    ReservedToolName { tool: String, reserved: String },
    /// A direct action's input schema already declares a business field named
    /// `operation`, which would collide with the idempotency key.
    DirectActionOperationCollision { operation: String, tool: String },
    /// CodeAct `read` was requested without a sandbox [`RuntimeBackend`].
    CodeActRequiresRuntime,
    /// Composed staged-write sessions require a sandbox [`RuntimeBackend`].
    StagedWritesRequireRuntime,
    /// `SurfacePreset::DirectOnly` has an action lacking a `direct_tool`
    /// without explicit opt-in to generic `execute`.
    DirectOnlyUnmarkedAction { operation: String },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedToolName { tool, reserved } => {
                write!(
                    f,
                    "direct tool '{tool}' collides with reserved resident tool '{reserved}'"
                )
            }
            Self::DirectActionOperationCollision { operation, tool } => {
                write!(
                    f,
                    "direct action '{tool}' ({operation}) declares an input property named 'operation'"
                )
            }
            Self::CodeActRequiresRuntime => {
                write!(f, "CodeAct read tool requires a sandbox RuntimeBackend")
            }
            Self::StagedWritesRequireRuntime => {
                write!(
                    f,
                    "composed staged-write sessions require a sandbox RuntimeBackend"
                )
            }
            Self::DirectOnlyUnmarkedAction { operation } => {
                write!(
                    f,
                    "DirectOnly preset has action '{operation}' without a direct_tool declaration"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// Sandbox runtime backend: either a single mutex-guarded [`Runtime`] or a
/// concurrent multi-slot [`RuntimePool`].
#[cfg(feature = "sandbox")]
#[derive(Clone)]
pub enum RuntimeBackend {
    Single(Arc<Mutex<Runtime>>),
    Pool(Arc<RuntimePool>),
}

#[cfg(feature = "sandbox")]
impl RuntimeBackend {
    pub fn single(runtime: Runtime) -> Self {
        Self::Single(Arc::new(Mutex::new(runtime)))
    }

    pub fn pool(pool: Arc<RuntimePool>) -> Self {
        Self::Pool(pool)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_read(
        &self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        handler: Arc<dyn Handler>,
        grant: &Grant,
        limits: &RunLimits,
        cancel: Option<&AtomicBool>,
    ) -> Outcome {
        match self {
            Self::Single(rt) => match rt.lock() {
                Ok(mut guard) => guard.run_with_format_and_cancel(
                    program, language, format, manifest, handler, grant, limits, cancel,
                ),
                Err(_) => Outcome::Error {
                    code: "runtime_unavailable".into(),
                    path: None,
                },
            },
            Self::Pool(pool) => pool.run_read(
                program, language, format, manifest, handler, grant, limits, cancel,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_write(
        &self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        session: &dyn WriteSession,
        grant: &Grant,
        limits: &RunLimits,
        cancel: Option<&AtomicBool>,
    ) -> Outcome {
        match self {
            Self::Single(rt) => match rt.lock() {
                Ok(mut guard) => guard.run_write_program_with_cancel(
                    program, language, format, manifest, session, grant, limits, cancel,
                ),
                Err(_) => {
                    session.abort("runtime_unavailable");
                    Outcome::Error {
                        code: "runtime_unavailable".into(),
                        path: None,
                    }
                }
            },
            Self::Pool(pool) => pool.run_write(
                program, language, format, manifest, session, grant, limits, cancel,
            ),
        }
    }
}

/// Configuration for the MCP tool & resource surface exposed by [`BlitzService`].
#[derive(Debug, Clone)]
pub struct SurfaceConfig {
    /// Optional prefix applied to resident tools (`status`, `read`, `execute`,
    /// `receipt`), e.g. `Some("cowboy_")` or `Some("memory_")`.
    pub tool_prefix: Option<String>,
    /// Optional MCP resource URI serving the generated TypeScript SDK, e.g.
    /// `Some("matrix://sdk/v1")` or `Some("cowboy://sdk/v1")`.
    pub sdk_resource_uri: Option<String>,
    /// Optional server instructions returned by `initialize` / `server/discover`.
    pub instructions: Option<String>,
    /// Whether to expose `<prefix>status`.
    pub expose_status: bool,
    /// Whether to expose manifest-declared `direct_tool` shortcuts.
    pub expose_direct_tools: bool,
    /// When `true`, `read` and composed `execute` also accept `code` as an
    /// alias for `program` (preserving compatibility with existing clients).
    pub accept_code_alias: bool,
    /// Upper bound on caller-supplied `timeout_ms` (clamped to `1..=60_000`).
    pub max_timeout_ms: u64,
}

impl Default for SurfaceConfig {
    fn default() -> Self {
        Self {
            tool_prefix: None,
            sdk_resource_uri: None,
            instructions: None,
            expose_status: true,
            expose_direct_tools: true,
            accept_code_alias: false,
            max_timeout_ms: 60_000,
        }
    }
}

impl SurfaceConfig {
    fn tool_name(&self, base: &str) -> String {
        match &self.tool_prefix {
            Some(prefix) => format!("{prefix}{base}"),
            None => base.to_owned(),
        }
    }
}

enum ParsedRead<'a> {
    Help(&'a str),
    Program {
        program: &'a str,
        language: &'a str,
        format: Format,
        timeout_ms: Option<u64>,
    },
    Error(Value),
}

fn parse_read_args<'a>(
    args: &'a Map<String, Value>,
    accept_code_alias: bool,
    max_timeout_ms: u64,
) -> ParsedRead<'a> {
    let has_help = args.contains_key("help");
    let prog_key = if args.contains_key("program") {
        Some("program")
    } else if accept_code_alias && args.contains_key("code") {
        Some("code")
    } else {
        None
    };
    if accept_code_alias && args.contains_key("program") && args.contains_key("code") {
        return ParsedRead::Error(error_payload("invalid_argument", Some("/program")));
    }
    if has_help == prog_key.is_some() {
        return ParsedRead::Error(error_payload("invalid_argument", None));
    }
    if has_help {
        if args.len() != 1 {
            return ParsedRead::Error(error_payload("invalid_argument", None));
        }
        return match args.get("help").and_then(Value::as_str) {
            Some(t) if !t.is_empty() && t.len() <= MAX_HELP_TOPIC => ParsedRead::Help(t),
            _ => ParsedRead::Error(error_payload("invalid_help", None)),
        };
    }
    let pk = prog_key.expect("checked Some above");
    for k in args.keys() {
        if k != pk && !matches!(k.as_str(), "language" | "format" | "timeout_ms") {
            return ParsedRead::Error(error_payload("invalid_argument", None));
        }
    }
    let Some(program) = args.get(pk).and_then(Value::as_str) else {
        return ParsedRead::Error(error_payload("invalid_argument", Some("/program")));
    };
    if program.len() > MAX_PROGRAM {
        return ParsedRead::Error(error_payload("invalid_argument", Some("/program")));
    }
    let language = match args.get("language") {
        None => "ts",
        Some(v) => match v.as_str() {
            Some(l @ ("ts" | "js")) => l,
            _ => return ParsedRead::Error(error_payload("invalid_argument", Some("/language"))),
        },
    };
    let format = match args.get("format") {
        None => Format::Body,
        Some(v) => match v.as_str().and_then(Format::parse) {
            Some(f) => f,
            None => return ParsedRead::Error(error_payload("invalid_argument", Some("/format"))),
        },
    };
    let timeout_ms = match args.get("timeout_ms") {
        None => None,
        Some(v) => match v.as_u64() {
            Some(ms) if ms >= 1 && ms <= max_timeout_ms.min(60_000) => Some(ms),
            _ => return ParsedRead::Error(error_payload("invalid_argument", Some("/timeout_ms"))),
        },
    };
    ParsedRead::Program {
        program,
        language,
        format,
        timeout_ms,
    }
}

#[cfg(feature = "sandbox")]
fn outcome_payload(outcome: Outcome) -> Value {
    match outcome {
        Outcome::Value {
            value,
            logs,
            calls,
            bytes,
            elapsed,
        } => {
            let mut out = json!({
                "value": value,
                "usage": {
                    "calls": calls,
                    "bytes": bytes,
                    "elapsed_ms": elapsed.as_millis() as u64,
                },
            });
            if let Some(logs) = logs {
                out["logs"] = json!(logs);
            }
            out
        }
        Outcome::Error { code, path } => error_payload(&code, path.as_deref()),
    }
}

// None selects the normal topic response.
#[cfg(feature = "preview")]
fn exact_operation_help(manifest: &Manifest, topic: &str, selector: &str) -> Option<Value> {
    let (_, suffix) = selector.split_once('.')?;
    if suffix.is_empty() && matches!(topic, "index" | "all" | "sdk") {
        return None;
    }
    let mut candidates = Vec::new();
    let mut matches_namespace = false;
    for op in &manifest.operations {
        if op.name == selector {
            return Some(blitz_manifest::operation_help(&manifest.revision, op));
        }
        matches_namespace |= op
            .name
            .strip_prefix(selector)
            .is_some_and(|rest| rest.starts_with('.'));
        if op
            .name
            .split_once('.')
            .is_some_and(|(namespace, _)| namespace == topic)
        {
            candidates.push(op.name.as_str());
        }
    }
    if matches_namespace {
        return None;
    }
    let mut error = error_payload("invalid_help", None);
    if !candidates.is_empty() {
        candidates.sort_unstable();
        let mut hint = String::from("Use help:'index' to list topics. Try");
        let mut separator = " ";
        for candidate in candidates.into_iter().take(3) {
            if hint.len() + separator.len() + candidate.len() > 299 {
                break;
            }
            hint.push_str(separator);
            hint.push_str(candidate);
            separator = ", ";
        }
        hint.push('.');
        error["error"]["hint"] = json!(hint);
    }
    Some(error)
}

/// Resolved capability table for one grant, driving `tools/list`, `status`,
/// handshake hints, and tool dispatch from a single source of truth.
#[derive(Debug, Clone)]
struct ServiceCapabilities {
    direct_tool_indices: Vec<usize>,
    status: bool,
    codeact_read: bool,
    execute_action: bool,
    execute_program: bool,
    receipt: bool,
}

impl ServiceCapabilities {
    fn execute(&self) -> bool {
        self.execute_action || self.execute_program
    }
}

/// Builder for [`BlitzService`].
pub struct BlitzServiceBuilder {
    manifest: Manifest,
    #[cfg(feature = "sandbox")]
    runtime: Option<RuntimeBackend>,
    handler: Arc<dyn Handler>,
    limits: RunLimits,
    grants: Arc<dyn GrantProvider>,
    action_executor: Option<Arc<dyn ActionExecutor>>,
    write_sessions: Option<Arc<dyn WriteSessionFactory>>,
    receipt_store: Option<Arc<dyn ReceiptStore>>,
    receipt_resolver: Option<Arc<dyn ReceiptResolver>>,
    receipt_authorizer: Option<ReceiptAuthorizer>,
    status_extender: Option<StatusExtender>,
    surface: SurfaceConfig,
    preset: Option<SurfacePreset>,
    expose_codeact_read: Option<bool>,
    expose_execute: Option<bool>,
    expose_receipt: Option<bool>,
    expose_status: Option<bool>,
    help_hints: bool,
    #[cfg(feature = "preview")]
    exact_help: bool,
}

impl BlitzServiceBuilder {
    pub fn with_action_executor(mut self, executor: Arc<dyn ActionExecutor>) -> Self {
        self.action_executor = Some(executor);
        self
    }

    pub fn with_write_sessions(mut self, factory: Arc<dyn WriteSessionFactory>) -> Self {
        self.write_sessions = Some(factory);
        self
    }

    pub fn with_receipt_store(mut self, store: Arc<dyn ReceiptStore>) -> Self {
        self.receipt_store = Some(store);
        self
    }

    pub fn with_receipt_resolver(mut self, resolver: Arc<dyn ReceiptResolver>) -> Self {
        self.receipt_resolver = Some(resolver);
        self
    }

    pub fn with_receipt_authorizer(mut self, authorizer: ReceiptAuthorizer) -> Self {
        self.receipt_authorizer = Some(authorizer);
        self
    }

    pub fn with_status_extender(mut self, extender: StatusExtender) -> Self {
        self.status_extender = Some(extender);
        self
    }

    pub fn with_surface(mut self, surface: SurfaceConfig) -> Self {
        self.surface = surface;
        self
    }

    /// Select an opinionated surface preset (`DirectOnly`, `Hybrid`, `CodeAct`).
    pub fn with_preset(mut self, preset: SurfacePreset) -> Self {
        self.preset = Some(preset);
        self
    }

    /// Explicitly enable or disable the CodeAct `read` tool.
    pub fn with_codeact_read(mut self, enabled: bool) -> Self {
        self.expose_codeact_read = Some(enabled);
        self
    }

    /// Explicitly enable or disable the generic `execute` tool.
    pub fn with_execute(mut self, enabled: bool) -> Self {
        self.expose_execute = Some(enabled);
        self
    }

    /// Explicitly enable or disable the `receipt` tool.
    pub fn with_receipt(mut self, enabled: bool) -> Self {
        self.expose_receipt = Some(enabled);
        self
    }

    /// Explicitly enable or disable the `status` tool.
    pub fn with_status(mut self, enabled: bool) -> Self {
        self.expose_status = Some(enabled);
        self
    }

    /// Advertise bounded help guidance in MCP handshake instructions.
    /// Enable this when the client exposes the read tool to its model.
    pub fn with_help_hints(mut self, enabled: bool) -> Self {
        self.help_hints = enabled;
        self
    }

    /// Enable exact operation selectors in revisioned help on the next channel.
    #[cfg(feature = "preview")]
    pub fn with_exact_help(mut self, enabled: bool) -> Self {
        self.exact_help = enabled;
        self
    }

    fn has_runtime(&self) -> bool {
        #[cfg(feature = "sandbox")]
        {
            self.runtime.is_some()
        }
        #[cfg(not(feature = "sandbox"))]
        {
            false
        }
    }

    /// Validate all surface, capability, and reserved-name invariants and build
    /// a [`BlitzService`].
    pub fn try_build(mut self) -> Result<BlitzService, ConfigError> {
        let has_runtime = self.has_runtime();

        // Apply preset defaults without overriding explicit builder toggles.
        if let Some(preset) = self.preset {
            match preset {
                SurfacePreset::DirectOnly => {
                    self.surface.expose_direct_tools = true;
                    if self.expose_codeact_read.is_none() {
                        self.expose_codeact_read = Some(false);
                    }
                    if self.expose_execute.is_none() {
                        self.expose_execute = Some(false);
                    }
                    if self.expose_status.is_none() {
                        self.expose_status = Some(self.status_extender.is_some());
                    }
                }
                SurfacePreset::Hybrid => {
                    self.surface.expose_direct_tools = true;
                    if self.expose_codeact_read.is_none() {
                        self.expose_codeact_read = Some(true);
                    }
                    if self.expose_execute.is_none() {
                        self.expose_execute = Some(true);
                    }
                }
                SurfacePreset::CodeAct => {
                    self.surface.expose_direct_tools = false;
                    if self.expose_codeact_read.is_none() {
                        self.expose_codeact_read = Some(true);
                    }
                    if self.expose_execute.is_none() {
                        self.expose_execute = Some(true);
                    }
                    if self.expose_status.is_none() {
                        self.expose_status = Some(self.status_extender.is_some());
                    }
                }
            }
        }

        let expose_codeact_read = self.expose_codeact_read.unwrap_or(has_runtime);
        let expose_execute = self.expose_execute.unwrap_or(has_runtime);
        let expose_receipt = self.expose_receipt.unwrap_or(true);
        let expose_status = self.expose_status.unwrap_or(self.surface.expose_status);

        if expose_codeact_read && !has_runtime {
            return Err(ConfigError::CodeActRequiresRuntime);
        }
        if self.write_sessions.is_some() && !has_runtime {
            return Err(ConfigError::StagedWritesRequireRuntime);
        }

        // Reserve all canonical resident tool names (both unprefixed and prefixed).
        let reserved_bases = ["status", "read", "execute", "receipt"];
        let mut reserved_names: Vec<String> = Vec::with_capacity(8);
        for base in reserved_bases {
            reserved_names.push(base.to_owned());
            let prefixed = self.surface.tool_name(base);
            if prefixed != base {
                reserved_names.push(prefixed);
            }
        }

        for op in &self.manifest.operations {
            if let Some(dt) = &op.direct_tool {
                if let Some(reserved) = reserved_names.iter().find(|r| r.as_str() == dt.name) {
                    return Err(ConfigError::ReservedToolName {
                        tool: dt.name.clone(),
                        reserved: reserved.clone(),
                    });
                }
                if op.kind == Kind::Action
                    && op
                        .input
                        .get("properties")
                        .and_then(Value::as_object)
                        .is_some_and(|props| props.contains_key("operation"))
                {
                    return Err(ConfigError::DirectActionOperationCollision {
                        operation: op.name.clone(),
                        tool: dt.name.clone(),
                    });
                }
            } else if self.preset == Some(SurfacePreset::DirectOnly)
                && op.kind == Kind::Action
                && self.action_executor.is_some()
                && !expose_execute
            {
                return Err(ConfigError::DirectOnlyUnmarkedAction {
                    operation: op.name.clone(),
                });
            }
        }

        let help = blitz_manifest::help(&self.manifest);
        #[cfg(feature = "preview")]
        let help = if self.exact_help {
            let mut help = help;
            if let Some(index) = help["index"].as_array_mut() {
                for entry in index.iter_mut().filter(|entry| entry.get("help").is_some()) {
                    if let Some(topic) = entry["topic"].as_str() {
                        entry["help"] = json!(format!("{topic}."));
                    }
                }
            }
            help
        } else {
            help
        };
        let sdk = blitz_manifest::sdk_document(&self.manifest);
        let effective_instructions =
            (self.help_hints && expose_codeact_read).then(|| self.help_instructions());
        let receipt_resolver = self.receipt_resolver.or_else(|| {
            self.receipt_store
                .clone()
                .map(|s| Arc::new(StoreReceiptResolver(s)) as Arc<dyn ReceiptResolver>)
        });

        Ok(BlitzService {
            manifest: self.manifest,
            help,
            sdk,
            #[cfg(feature = "sandbox")]
            runtime: self.runtime,
            handler: self.handler,
            limits: self.limits,
            grants: self.grants,
            action_executor: self.action_executor,
            write_sessions: self.write_sessions,
            receipt_store: self.receipt_store,
            receipt_resolver,
            receipt_authorizer: self.receipt_authorizer,
            status_extender: self.status_extender,
            surface: self.surface,
            expose_codeact_read,
            expose_execute,
            expose_receipt,
            expose_status,
            effective_instructions,
            direct_capacity: Arc::new(Capacity::default()),
            #[cfg(feature = "preview")]
            exact_help: self.exact_help,
        })
    }

    pub fn build(self) -> BlitzService {
        self.try_build()
            .unwrap_or_else(|e| panic!("invalid BlitzService configuration: {e}"))
    }

    fn help_instructions(&self) -> String {
        const HINT_BUDGET: usize = 512;
        let read = self.surface.tool_name("read");
        let mut hints = format!(
            "Use {read} with help=index for topic names, then help=<topic> for TypeScript signatures. Reuse help by revision."
        );
        #[cfg(feature = "preview")]
        let exact_hint = if self.exact_help {
            " Use help=<namespace.operation> for one signature or action contract."
        } else {
            ""
        };
        #[cfg(not(feature = "preview"))]
        let exact_hint = "";
        if hints.len() + exact_hint.len() > HINT_BUDGET {
            hints = "Use the read tool with help=index for topic names, then help=<topic> for TypeScript signatures. Reuse help by revision.".into();
        }
        hints.push_str(exact_hint);
        if self.surface.expose_direct_tools {
            let mut shortcuts: Vec<_> = self
                .manifest
                .operations
                .iter()
                .filter_map(|op| {
                    let tool = op.direct_tool.as_ref()?;
                    (op.kind == Kind::Read || self.action_executor.is_some())
                        .then_some((&tool.name, &op.name))
                })
                .collect();
            shortcuts.sort_unstable();
            for (tool, operation) in shortcuts.into_iter().take(8) {
                let pointer = format!("\n{tool}: {read}(help={operation})");
                if pointer.len() <= 80 && hints.len() + pointer.len() <= HINT_BUDGET {
                    hints.push_str(&pointer);
                }
            }
        }
        match &self.surface.instructions {
            Some(custom) if !custom.is_empty() => format!("{custom}\n\n{hints}"),
            _ => hints,
        }
    }
}

/// Complete transport-neutral Blitz MCP service supporting direct tools,
/// CodeAct reads, single-action writes, composed staged-write transactions,
/// operation receipts, and SDK resources.
#[derive(Clone)]
pub struct BlitzService {
    manifest: Manifest,
    help: Value,
    sdk: String,
    #[cfg(feature = "sandbox")]
    runtime: Option<RuntimeBackend>,
    handler: Arc<dyn Handler>,
    limits: RunLimits,
    grants: Arc<dyn GrantProvider>,
    action_executor: Option<Arc<dyn ActionExecutor>>,
    write_sessions: Option<Arc<dyn WriteSessionFactory>>,
    receipt_store: Option<Arc<dyn ReceiptStore>>,
    receipt_resolver: Option<Arc<dyn ReceiptResolver>>,
    receipt_authorizer: Option<ReceiptAuthorizer>,
    status_extender: Option<StatusExtender>,
    surface: SurfaceConfig,
    expose_codeact_read: bool,
    expose_execute: bool,
    expose_receipt: bool,
    expose_status: bool,
    effective_instructions: Option<String>,
    direct_capacity: Arc<Capacity>,
    #[cfg(feature = "preview")]
    exact_help: bool,
}

impl BlitzService {
    /// Create a builder backed by a sandbox [`RuntimeBackend`] (CodeAct + optional direct tools).
    #[cfg(feature = "sandbox")]
    pub fn builder(
        manifest: Manifest,
        runtime: RuntimeBackend,
        handler: Arc<dyn Handler>,
        limits: RunLimits,
        grants: Arc<dyn GrantProvider>,
    ) -> BlitzServiceBuilder {
        BlitzServiceBuilder {
            manifest,
            runtime: Some(runtime),
            handler,
            limits,
            grants,
            action_executor: None,
            write_sessions: None,
            receipt_store: None,
            receipt_resolver: None,
            receipt_authorizer: None,
            status_extender: None,
            surface: SurfaceConfig::default(),
            preset: None,
            expose_codeact_read: None,
            expose_execute: None,
            expose_receipt: None,
            expose_status: None,
            help_hints: false,
            #[cfg(feature = "preview")]
            exact_help: false,
        }
    }

    /// Create a zero-sandbox `DirectOnly` builder requiring no sandbox runtime
    /// or binaries. All direct tools enforce the same ingress, grant, budget,
    /// output validation, and write-safety invariants as sandboxed runs.
    pub fn direct_builder(
        manifest: Manifest,
        handler: Arc<dyn Handler>,
        limits: RunLimits,
        grants: Arc<dyn GrantProvider>,
    ) -> BlitzServiceBuilder {
        BlitzServiceBuilder {
            manifest,
            #[cfg(feature = "sandbox")]
            runtime: None,
            handler,
            limits,
            grants,
            action_executor: None,
            write_sessions: None,
            receipt_store: None,
            receipt_resolver: None,
            receipt_authorizer: None,
            status_extender: None,
            surface: SurfaceConfig {
                expose_direct_tools: true,
                expose_status: false,
                ..SurfaceConfig::default()
            },
            preset: Some(SurfacePreset::DirectOnly),
            expose_codeact_read: Some(false),
            expose_execute: Some(false),
            expose_receipt: None,
            expose_status: None,
            help_hints: false,
            #[cfg(feature = "preview")]
            exact_help: false,
        }
    }

    fn has_runtime(&self) -> bool {
        #[cfg(feature = "sandbox")]
        {
            self.runtime.is_some()
        }
        #[cfg(not(feature = "sandbox"))]
        {
            false
        }
    }

    /// Single capability table used consistently for listing, status, and dispatch.
    fn capabilities_for_grant(&self, grant: &Grant) -> ServiceCapabilities {
        let has_scope = !grant.scopes.is_empty();
        let has_runtime = self.has_runtime();
        let mut direct_tool_indices = Vec::new();
        if self.surface.expose_direct_tools {
            for (idx, op) in self.manifest.operations.iter().enumerate() {
                if op.direct_tool.is_none() {
                    continue;
                }
                if op.kind == Kind::Action && (self.action_executor.is_none() || !has_scope) {
                    continue;
                }
                direct_tool_indices.push(idx);
            }
        }
        ServiceCapabilities {
            direct_tool_indices,
            status: self.expose_status,
            codeact_read: self.expose_codeact_read && has_runtime,
            execute_action: self.expose_execute && self.action_executor.is_some() && has_scope,
            execute_program: self.expose_execute
                && self.write_sessions.is_some()
                && has_runtime
                && has_scope,
            receipt: self.expose_receipt && self.receipt_resolver.is_some(),
        }
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn surface(&self) -> &SurfaceConfig {
        &self.surface
    }

    pub fn instructions(&self) -> Option<&str> {
        self.effective_instructions
            .as_deref()
            .or(self.surface.instructions.as_deref())
    }

    pub fn direct_capacity(&self) -> &Capacity {
        &self.direct_capacity
    }

    pub fn codeact_read_enabled(&self) -> bool {
        self.expose_codeact_read && self.has_runtime()
    }

    pub fn execute_enabled(&self) -> bool {
        self.expose_execute
            && (self.action_executor.is_some()
                || (self.write_sessions.is_some() && self.has_runtime()))
    }

    pub fn receipt_enabled(&self) -> bool {
        self.expose_receipt && self.receipt_resolver.is_some()
    }

    fn find_operation(&self, name: &str) -> Option<&Operation> {
        self.manifest.operations.iter().find(|o| o.name == name)
    }

    fn find_direct_tool_for_caps(
        &self,
        caps: &ServiceCapabilities,
        tool_name: &str,
    ) -> Option<&Operation> {
        caps.direct_tool_indices
            .iter()
            .map(|&idx| &self.manifest.operations[idx])
            .find(|o| {
                o.direct_tool
                    .as_ref()
                    .is_some_and(|dt| dt.name == tool_name)
            })
    }

    /// Tool definitions advertised for the current grant, in fixed order.
    pub fn tools_json(&self) -> Vec<Value> {
        let grant = self.grants.current();
        self.tools_json_for_grant(&grant)
    }

    /// Tool definitions advertised for `grant`, in fixed order.
    pub fn tools_json_for_grant(&self, grant: &Grant) -> Vec<Value> {
        let caps = self.capabilities_for_grant(grant);
        let mut out = Vec::new();
        let execute_envelope_output_schema: Value = serde_json::from_str::<Value>(EXECUTE_TOOL)
            .expect("execute.json parses")["outputSchema"]
            .clone();

        for &idx in &caps.direct_tool_indices {
            let op = &self.manifest.operations[idx];
            let dt = op.direct_tool.as_ref().expect("direct_tool checked");
            let mut schema = op.input.clone();
            let mut desc = dt.description.as_deref().unwrap_or(&op.summary).to_owned();
            let (output_schema, idempotent_hint) = if op.kind == Kind::Action {
                let replay_safe = op.guarantee.as_deref() == Some("idempotent_by_scoped_id")
                    && self.receipt_store.is_some();
                if let Some(obj) = schema.as_object_mut() {
                    let props = obj.entry("properties").or_insert_with(|| json!({}));
                    if let Some(pmap) = props.as_object_mut() {
                        pmap.insert(
                            "operation".into(),
                            json!({"type": "string", "minLength": 1, "maxLength": 128}),
                        );
                    }
                    if op.guarantee.as_deref() == Some("idempotent_by_scoped_id") {
                        let req = obj.entry("required").or_insert_with(|| json!([]));
                        if let Some(arr) = req.as_array_mut()
                            && !arr.iter().any(|v| v.as_str() == Some("operation"))
                        {
                            arr.push(json!("operation"));
                        }
                    }
                }
                if let Some(domain) = op.action.as_ref().and_then(|a| a.domain.as_deref())
                    && !desc.contains(domain)
                {
                    desc.push_str(&format!(" Receipt domain: {domain}."));
                }
                (execute_envelope_output_schema.clone(), replay_safe)
            } else {
                (op.output.clone(), dt.idempotent)
            };
            out.push(json!({
                "name": dt.name,
                "description": desc,
                "inputSchema": schema,
                "outputSchema": output_schema,
                "annotations": {
                    "readOnlyHint": op.kind == Kind::Read,
                    "destructiveHint": dt.destructive,
                    "idempotentHint": idempotent_hint,
                    "openWorldHint": op.action.as_ref().is_some_and(|a| a.external_effects),
                },
            }));
        }

        if caps.status {
            let mut status: Value = serde_json::from_str(STATUS_TOOL).expect("status.json parses");
            status["name"] = json!(self.surface.tool_name("status"));
            out.push(status);
        }

        if caps.codeact_read {
            let mut read: Value = serde_json::from_str(READ_TOOL).expect("read.json parses");
            read["name"] = json!(self.surface.tool_name("read"));
            if self.surface.accept_code_alias {
                let mut prog = read["inputSchema"]["oneOf"][0].clone();
                if let Some(props) = prog["properties"].as_object_mut() {
                    props.insert("code".into(), json!({"type": "string", "maxLength": 32768}));
                }
                if let Some(obj) = prog.as_object_mut() {
                    obj.remove("required");
                }
                read["inputSchema"]["oneOf"][0] = prog;
            }
            out.push(read);
        }

        if caps.execute() {
            let mut exec: Value = serde_json::from_str(EXECUTE_TOOL).expect("execute.json parses");
            exec["name"] = json!(self.surface.tool_name("execute"));
            let mut branches = Vec::new();
            if caps.execute_action {
                branches.push(exec["inputSchema"]["oneOf"][0].clone());
            }
            if caps.execute_program {
                let mut prog = exec["inputSchema"]["oneOf"][1].clone();
                if self.surface.accept_code_alias {
                    if let Some(props) = prog["properties"].as_object_mut() {
                        props.insert("code".into(), json!({"type": "string", "maxLength": 32768}));
                    }
                    prog["required"] = json!(["operation"]);
                }
                branches.push(prog);
            }
            if branches.len() == 1 {
                let mut single = branches.remove(0);
                single["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
                single["type"] = json!("object");
                exec["inputSchema"] = single;
            } else {
                exec["inputSchema"]["oneOf"] = Value::Array(branches);
            }
            out.push(exec);
        }

        if caps.receipt {
            let mut rcpt: Value = serde_json::from_str(RECEIPT_TOOL).expect("receipt.json parses");
            rcpt["name"] = json!(self.surface.tool_name("receipt"));
            out.push(rcpt);
        }

        out
    }

    /// Resources exposed via `resources/list`.
    pub fn resources_json(&self) -> Vec<Value> {
        let Some(uri) = &self.surface.sdk_resource_uri else {
            return Vec::new();
        };
        vec![json!({
            "uri": uri,
            "name": format!("{} SDK", self.manifest.server),
            "description": format!("TypeScript declarations and action catalog for {}", self.manifest.server),
            "mimeType": "text/typescript",
        })]
    }

    /// Read one resource via `resources/read`.
    pub fn read_resource(&self, uri: &str) -> Option<Value> {
        let expected = self.surface.sdk_resource_uri.as_deref()?;
        if uri != expected {
            return None;
        }
        Some(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "text/typescript",
                "text": self.sdk,
            }]
        }))
    }

    pub fn status(&self) -> Value {
        self.status_with_grant(&self.grants.current())
    }

    pub fn status_with_grant(&self, grant: &Grant) -> Value {
        let caps = self.capabilities_for_grant(grant);
        let has_any_write = caps.execute()
            || caps
                .direct_tool_indices
                .iter()
                .any(|&i| self.manifest.operations[i].kind == Kind::Action);
        let mut base = status_payload_full(
            &self.manifest,
            grant,
            has_any_write,
            caps.execute_program,
            caps.receipt,
        );
        if let Some(features) = base.get_mut("features").and_then(Value::as_object_mut) {
            features.insert("read".into(), json!(caps.codeact_read));
            if !caps.direct_tool_indices.is_empty() {
                features.insert("direct_tools".into(), json!(true));
            }
        }
        if let Some(ext) = &self.status_extender
            && let Some(obj) = base.as_object_mut()
        {
            for (k, v) in ext(grant) {
                if !obj.contains_key(&k) {
                    obj.insert(k, v);
                }
            }
        }
        base
    }

    pub fn help(&self, topic: &str) -> Value {
        if topic == "index" {
            return json!({
                "revision": self.help["revision"],
                "index": self.help["index"],
            });
        }
        if topic == "all" || topic == "sdk" {
            return json!({
                "revision": self.help["revision"],
                "sdk": self.sdk,
            });
        }
        let lookup = topic.split('.').next().unwrap_or(topic);
        #[cfg(feature = "preview")]
        if self.exact_help
            && let Some(result) = exact_operation_help(&self.manifest, lookup, topic)
        {
            return result;
        }
        match self.help["topics"].get(lookup) {
            Some(entry) => {
                let mut result = entry.clone();
                result["revision"] = self.help["revision"].clone();
                result["topic"] = json!(lookup);
                #[cfg(feature = "preview")]
                if self.exact_help {
                    result["matched"] = json!("topic");
                }
                result
            }
            None => error_payload("invalid_help", None),
        }
    }

    /// Execute one `read` call synchronously under `grant`.
    pub fn read_with_grant(
        &self,
        grant: &Grant,
        args: &Map<String, Value>,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        if !self.codeact_read_enabled() {
            return error_payload("unsupported_in_era", None);
        }
        match parse_read_args(
            args,
            self.surface.accept_code_alias,
            self.surface.max_timeout_ms,
        ) {
            ParsedRead::Error(err) => err,
            ParsedRead::Help(topic) => self.help(topic),
            ParsedRead::Program {
                program,
                language,
                format,
                timeout_ms,
            } => {
                #[cfg(feature = "sandbox")]
                {
                    let Some(runtime) = &self.runtime else {
                        return error_payload("runtime_unavailable", None);
                    };
                    let mut limits = self.limits.clone();
                    if let Some(ms) = timeout_ms {
                        limits.timeout = Duration::from_millis(ms);
                    }
                    let outcome = runtime.run_read(
                        program,
                        language,
                        format,
                        &self.manifest,
                        self.handler.clone(),
                        grant,
                        &limits,
                        cancel,
                    );
                    outcome_payload(outcome)
                }
                #[cfg(not(feature = "sandbox"))]
                {
                    let _ = (grant, program, language, format, timeout_ms, cancel);
                    error_payload("runtime_unavailable", None)
                }
            }
        }
    }

    /// Execute one `execute` call (either single-action or composed staged-write)
    /// under `grant`.
    pub fn execute_with_grant(
        &self,
        grant: &Grant,
        args: &Map<String, Value>,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        let raw_bytes = match serde_json::to_vec(&Value::Object(args.clone())) {
            Ok(b) => b,
            Err(_) => {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("invalid_argument"),
                    receipt: None,
                }
                .to_json();
            }
        };
        let raw_map = match parse_raw_json(&raw_bytes) {
            Ok(Raw::Obj(m)) => m,
            Ok(_) => {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("invalid_argument"),
                    receipt: None,
                }
                .to_json();
            }
            Err(e) => {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code(e.code),
                    receipt: None,
                }
                .to_json();
            }
        };
        self.execute_raw_with_grant(grant, &raw_map, cancel)
    }

    fn execute_raw_with_grant(
        &self,
        grant: &Grant,
        raw_args: &BTreeMap<String, Raw>,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        if grant.scopes.is_empty() {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("permission_denied"),
                receipt: None,
            }
            .to_json();
        }
        let has_action = raw_args.contains_key("action");
        let prog_key = if raw_args.contains_key("program") {
            Some("program")
        } else if self.surface.accept_code_alias && raw_args.contains_key("code") {
            Some("code")
        } else {
            None
        };
        if has_action == prog_key.is_some() {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            }
            .to_json();
        }
        if has_action {
            self.execute_single_action_raw(grant, raw_args).to_json()
        } else {
            let mut decoded = Map::with_capacity(raw_args.len());
            for (k, v) in raw_args {
                match raw_to_json(v) {
                    Ok(val) => {
                        decoded.insert(k.clone(), val);
                    }
                    Err(code) => {
                        return ExecuteOutcome::Rejected {
                            error: write_error_from_code(code),
                            receipt: None,
                        }
                        .to_json();
                    }
                }
            }
            self.execute_staged_program(grant, &decoded, prog_key.unwrap(), cancel)
        }
    }

    fn execute_single_action_raw(
        &self,
        grant: &Grant,
        args: &BTreeMap<String, Raw>,
    ) -> ExecuteOutcome {
        let Some(executor) = &self.action_executor else {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("unsupported_in_era"),
                receipt: None,
            };
        };
        for k in args.keys() {
            if !matches!(k.as_str(), "action" | "arguments" | "operation") {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("invalid_argument"),
                    receipt: None,
                };
            }
        }
        let Some(Raw::Str(action_name)) = args.get("action") else {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            };
        };
        let Some(op) = self.find_operation(action_name) else {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("not_found"),
                receipt: None,
            };
        };
        if op.kind != Kind::Action {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            };
        }
        let Some(raw_args_val) = args.get("arguments") else {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            };
        };
        if !matches!(raw_args_val, Raw::Obj(_)) {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            };
        }
        let operation = match args.get("operation") {
            None => None,
            Some(Raw::Str(s)) => match OperationId::parse(s) {
                Ok(id) => Some(id),
                Err(error) => {
                    return ExecuteOutcome::Rejected {
                        error,
                        receipt: None,
                    };
                }
            },
            Some(_) => {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("invalid_argument"),
                    receipt: None,
                };
            }
        };

        let replay_safe = op.guarantee.as_deref() == Some("idempotent_by_scoped_id");
        if replay_safe {
            if operation.is_none() {
                let mut err = write_error_from_code("invalid_argument");
                err.hint = Some(
                    "Replay-safe actions require a stable `operation` ID. Field: /operation".into(),
                );
                return ExecuteOutcome::Rejected {
                    error: err,
                    receipt: None,
                };
            }
            if self.receipt_store.is_none() {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("runtime_unavailable"),
                    receipt: None,
                };
            }
        }

        let timeout = Duration::from_millis(op.budgets.timeout_ms).min(self.limits.timeout);
        let deadline = Instant::now() + timeout;
        let canon = match validate_parsed_input(op, raw_args_val, deadline) {
            Ok(c) => c,
            Err(code) => {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code(code),
                    receipt: None,
                };
            }
        };

        // Live target authorization BEFORE claim, replay, confirmation, or dispatch
        // so revoked or narrowed grants can never disclose stored committed values.
        let auth_res = catch_unwind(AssertUnwindSafe(|| {
            executor.authorize(action_name, &canon, grant, deadline)
        }));
        let mut scope = match auth_res {
            Ok(Ok(s)) => s,
            Ok(Err(r)) => {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code(r.code()),
                    receipt: None,
                };
            }
            Err(_) => {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("permission_denied"),
                    receipt: None,
                };
            }
        };
        scope.scopes.retain(|s| grant.scopes.contains(s));
        if scope.scopes.is_empty() {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("permission_denied"),
                receipt: None,
            };
        }
        if Instant::now() >= deadline {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("deadline_exceeded"),
                receipt: None,
            };
        }

        // Enforce confirmation gate before claiming or dispatching confirmed actions.
        if op.action.as_ref().is_some_and(|a| a.requires_confirmation) {
            let confirm_res = catch_unwind(AssertUnwindSafe(|| {
                executor.confirm(action_name, &canon, grant, deadline)
            }));
            match confirm_res {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    return ExecuteOutcome::Rejected {
                        error,
                        receipt: None,
                    };
                }
                Err(_) => {
                    return ExecuteOutcome::Rejected {
                        error: write_error_from_code("confirmation_required"),
                        receipt: None,
                    };
                }
            }
            if Instant::now() >= deadline {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("deadline_exceeded"),
                    receipt: None,
                };
            }
        }

        // Deduplication key binds to grant.session (stable across grant.revision)
        // so revocation or grant refresh cannot permit a second execution.
        let domain = op.action.as_ref().and_then(|a| a.domain.as_deref());
        let canon_bytes = blitz_manifest::canonical(&to_json(&canon)).into_bytes();
        let fp = operation_fingerprint(&grant.session, domain, "action", action_name, &canon_bytes);

        if let (Some(store), Some(op_id)) = (&self.receipt_store, &operation) {
            match store.claim_pending(&grant.session, domain, op_id, &fp) {
                Ok(ClaimResult::Claimed(_)) => {}
                Ok(ClaimResult::AlreadyCommitted(rec)) => {
                    let value = match &rec.status {
                        ReceiptStatus::Committed { value } => value.clone(),
                        _ => Value::Null,
                    };
                    return ExecuteOutcome::Done {
                        value,
                        receipt: Some(rec),
                    };
                }
                Ok(ClaimResult::AlreadyAborted(rec)) => {
                    let error = match &rec.status {
                        ReceiptStatus::Aborted { error } => error.clone(),
                        _ => write_error_from_code("backend_error"),
                    };
                    return ExecuteOutcome::Rejected {
                        error,
                        receipt: Some(rec),
                    };
                }
                Ok(ClaimResult::InFlight(rec)) => {
                    return ExecuteOutcome::Pending { receipt: rec };
                }
                Ok(ClaimResult::Conflict) => {
                    return ExecuteOutcome::Rejected {
                        error: write_error_from_code("operation_conflict"),
                        receipt: None,
                    };
                }
                Err(error) => {
                    return ExecuteOutcome::Rejected {
                        error,
                        receipt: None,
                    };
                }
            }
        }

        let outcome = match catch_unwind(AssertUnwindSafe(|| {
            executor.execute(action_name, &canon, operation.as_ref(), grant, deadline)
        })) {
            Ok(out) => out,
            Err(_) => ExecuteOutcome::Unknown {
                operation: operation.as_ref().map(|id| id.as_str().to_owned()),
                domain: domain.map(str::to_owned),
                error: write_error_from_code("backend_error"),
            },
        };

        if let (Some(store), Some(op_id)) = (&self.receipt_store, &operation) {
            match outcome {
                ExecuteOutcome::Done { value, .. } => {
                    match store.commit(&grant.session, domain, op_id, value.clone()) {
                        Ok(rec) => {
                            return ExecuteOutcome::Done {
                                value,
                                receipt: Some(rec),
                            };
                        }
                        Err(error) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: domain.map(str::to_owned),
                                error,
                            };
                        }
                    }
                }
                ExecuteOutcome::Rejected { error, .. } => {
                    match store.abort(&grant.session, domain, op_id, error.clone()) {
                        Ok(rec) => {
                            return ExecuteOutcome::Rejected {
                                error,
                                receipt: Some(rec),
                            };
                        }
                        Err(store_err) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: domain.map(str::to_owned),
                                error: store_err,
                            };
                        }
                    }
                }
                other => return other,
            }
        }
        outcome
    }

    fn execute_staged_program(
        &self,
        grant: &Grant,
        args: &Map<String, Value>,
        prog_key: &str,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        let Some(factory) = &self.write_sessions else {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("unsupported_in_era"),
                receipt: None,
            }
            .to_json();
        };
        if self.surface.accept_code_alias
            && args.contains_key("program")
            && args.contains_key("code")
        {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            }
            .to_json();
        }
        for k in args.keys() {
            if k != prog_key
                && !matches!(
                    k.as_str(),
                    "operation" | "language" | "format" | "timeout_ms"
                )
            {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("invalid_argument"),
                    receipt: None,
                }
                .to_json();
            }
        }
        let Some(program) = args.get(prog_key).and_then(Value::as_str) else {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            }
            .to_json();
        };
        if program.len() > MAX_PROGRAM {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            }
            .to_json();
        }
        let op_id = match args
            .get("operation")
            .and_then(Value::as_str)
            .map(OperationId::parse)
        {
            Some(Ok(id)) => id,
            _ => {
                return ExecuteOutcome::Rejected {
                    error: write_error_from_code("invalid_argument"),
                    receipt: None,
                }
                .to_json();
            }
        };
        let language = match args.get("language") {
            None => "ts",
            Some(v) => match v.as_str() {
                Some(l @ ("ts" | "js")) => l,
                _ => {
                    return ExecuteOutcome::Rejected {
                        error: write_error_from_code("invalid_argument"),
                        receipt: None,
                    }
                    .to_json();
                }
            },
        };
        let format = match args.get("format") {
            None => Format::Body,
            Some(v) => match v.as_str().and_then(Format::parse) {
                Some(f) => f,
                None => {
                    return ExecuteOutcome::Rejected {
                        error: write_error_from_code("invalid_argument"),
                        receipt: None,
                    }
                    .to_json();
                }
            },
        };
        let mut limits = self.limits.clone();
        if let Some(v) = args.get("timeout_ms") {
            match v.as_u64() {
                Some(ms) if ms >= 1 && ms <= self.surface.max_timeout_ms.min(60_000) => {
                    limits.timeout = Duration::from_millis(ms);
                }
                _ => {
                    return ExecuteOutcome::Rejected {
                        error: write_error_from_code("invalid_argument"),
                        receipt: None,
                    }
                    .to_json();
                }
            }
        }

        let fmt_tag = match format {
            Format::Body => "body",
            Format::Module => "module",
        };
        let target = format!("{language}:{fmt_tag}");
        let fp =
            operation_fingerprint(&grant.session, None, "program", &target, program.as_bytes());

        if let Some(store) = &self.receipt_store {
            match store.claim_pending(&grant.session, None, &op_id, &fp) {
                Ok(ClaimResult::Claimed(_)) => {}
                Ok(ClaimResult::AlreadyCommitted(rec)) => {
                    let value = match &rec.status {
                        ReceiptStatus::Committed { value } => value.clone(),
                        _ => Value::Null,
                    };
                    return ExecuteOutcome::Done {
                        value,
                        receipt: Some(rec),
                    }
                    .to_json();
                }
                Ok(ClaimResult::AlreadyAborted(rec)) => {
                    let error = match &rec.status {
                        ReceiptStatus::Aborted { error } => error.clone(),
                        _ => write_error_from_code("backend_error"),
                    };
                    return ExecuteOutcome::Rejected {
                        error,
                        receipt: Some(rec),
                    }
                    .to_json();
                }
                Ok(ClaimResult::InFlight(rec)) => {
                    return ExecuteOutcome::Pending { receipt: rec }.to_json();
                }
                Ok(ClaimResult::Conflict) => {
                    return ExecuteOutcome::Rejected {
                        error: write_error_from_code("operation_conflict"),
                        receipt: None,
                    }
                    .to_json();
                }
                Err(error) => {
                    return ExecuteOutcome::Rejected {
                        error,
                        receipt: None,
                    }
                    .to_json();
                }
            }
        }

        let session = match factory.open(grant, &op_id, &fp) {
            Ok(s) => s,
            Err(error) => {
                let rec = self
                    .receipt_store
                    .as_ref()
                    .and_then(|s| s.abort(&grant.session, None, &op_id, error.clone()).ok());
                return ExecuteOutcome::Rejected {
                    error,
                    receipt: rec,
                }
                .to_json();
            }
        };

        #[cfg(feature = "sandbox")]
        let Some(runtime) = &self.runtime else {
            let err = write_error_from_code("runtime_unavailable");
            let rec = self
                .receipt_store
                .as_ref()
                .and_then(|s| s.abort(&grant.session, None, &op_id, err.clone()).ok());
            return ExecuteOutcome::Rejected {
                error: err,
                receipt: rec,
            }
            .to_json();
        };
        #[cfg(not(feature = "sandbox"))]
        {
            let _ = (program, language, format, limits, cancel, session);
            let err = write_error_from_code("runtime_unavailable");
            let rec = self
                .receipt_store
                .as_ref()
                .and_then(|s| s.abort(&grant.session, None, &op_id, err.clone()).ok());
            ExecuteOutcome::Rejected {
                error: err,
                receipt: rec,
            }
            .to_json()
        }

        #[cfg(feature = "sandbox")]
        let outcome = runtime.run_write(
            program,
            language,
            format,
            &self.manifest,
            session.as_ref(),
            grant,
            &limits,
            cancel,
        );
        #[cfg(feature = "sandbox")]
        match outcome {
            Outcome::Value {
                value,
                logs,
                calls,
                bytes,
                elapsed,
            } => {
                let rec = match &self.receipt_store {
                    Some(s) => match s.commit(&grant.session, None, &op_id, value.clone()) {
                        Ok(r) => Some(r),
                        Err(error) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: None,
                                error,
                            }
                            .to_json();
                        }
                    },
                    None => None,
                };
                let mut out = json!({
                    "outcome": "done",
                    "value": value,
                    "usage": {
                        "calls": calls,
                        "bytes": bytes,
                        "elapsed_ms": elapsed.as_millis() as u64,
                    },
                });
                if let Some(r) = rec {
                    out["receipt"] = r.to_json();
                }
                if let Some(logs) = logs {
                    out["logs"] = json!(logs);
                }
                out
            }
            Outcome::Error { code, path } => {
                let mut err = write_error_from_code(&code);
                if let Some(p) = path {
                    let base = err.hint.unwrap_or_default();
                    err.hint = Some(format!("{base} Field: {p}").trim().to_owned());
                }
                let rec = match &self.receipt_store {
                    Some(s) => match s.abort(&grant.session, None, &op_id, err.clone()) {
                        Ok(r) => Some(r),
                        Err(store_err) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: None,
                                error: store_err,
                            }
                            .to_json();
                        }
                    },
                    None => None,
                };
                ExecuteOutcome::Rejected {
                    error: err,
                    receipt: rec,
                }
                .to_json()
            }
        }
    }

    /// Resolve an operation receipt without running code or side effects.
    pub fn receipt_with_grant(&self, grant: &Grant, args: &Map<String, Value>) -> Value {
        if !self.receipt_enabled() {
            return error_payload("unsupported_in_era", None);
        }
        let Some(resolver) = &self.receipt_resolver else {
            return error_payload("unsupported_in_era", None);
        };
        if grant.scopes.is_empty() {
            return error_payload("permission_denied", None);
        }
        for k in args.keys() {
            if !matches!(k.as_str(), "operation" | "domain") {
                return error_payload("invalid_argument", None);
            }
        }
        let op_id = match args
            .get("operation")
            .and_then(Value::as_str)
            .map(OperationId::parse)
        {
            Some(Ok(id)) => id,
            _ => return error_payload("invalid_argument", Some("/operation")),
        };
        let domain = match args.get("domain") {
            None => None,
            Some(v) => match v.as_str().map(validate_domain) {
                Some(Ok(d)) => Some(d),
                _ => return error_payload("invalid_argument", Some("/domain")),
            },
        };
        if let Some(auth) = &self.receipt_authorizer {
            match catch_unwind(AssertUnwindSafe(|| auth(grant, &op_id, domain))) {
                Ok(Ok(())) => {}
                Ok(Err(r)) => return error_payload(r.code(), None),
                Err(_) => return error_payload("permission_denied", None),
            }
        }
        resolver.resolve(grant, &op_id, domain).to_json()
    }

    fn execute_direct_tool_raw(
        &self,
        grant: &Grant,
        op: &Operation,
        raw_args: &BTreeMap<String, Raw>,
    ) -> Value {
        if grant.scopes.is_empty() {
            return error_payload("permission_denied", None);
        }
        match op.kind {
            Kind::Read => {
                if !self.direct_capacity.try_acquire() {
                    return error_payload("capacity", None);
                }
                struct DirectPermit(Arc<Capacity>);
                impl Drop for DirectPermit {
                    fn drop(&mut self) {
                        self.0.release();
                    }
                }
                let _permit = DirectPermit(self.direct_capacity.clone());

                let timeout = Duration::from_millis(op.budgets.timeout_ms).min(self.limits.timeout);
                let deadline = Instant::now() + timeout;
                let raw_obj = Raw::Obj(raw_args.clone());
                let canon = match validate_parsed_input(op, &raw_obj, deadline) {
                    Ok(c) => c,
                    Err(code) => return error_payload(code, None),
                };
                let auth_res = catch_unwind(AssertUnwindSafe(|| {
                    self.handler.authorize(grant, &op.name, &canon, deadline)
                }));
                let mut scope: Scope = match auth_res {
                    Ok(Ok(s)) => s,
                    Ok(Err(r)) => return error_payload(r.code(), None),
                    Err(_) => return error_payload("permission_denied", None),
                };
                scope.scopes.retain(|s| grant.scopes.contains(s));
                if scope.scopes.is_empty() {
                    return error_payload("permission_denied", None);
                }
                if Instant::now() >= deadline {
                    return error_payload("deadline_exceeded", None);
                }

                let max_rows = op.budgets.max_rows.min(self.limits.rows);
                let max_bytes = op
                    .budgets
                    .max_bytes
                    .min(self.limits.bytes)
                    .min(self.limits.max_output as u64);
                let mut budget = RunBudget::new(1, max_rows, max_bytes);
                let reservation = match budget.dispatch(max_rows, max_bytes) {
                    Ok(r) => r,
                    Err(_) => return error_payload("budget_exhausted", None),
                };

                let ctx = CallContext {
                    deadline,
                    max_rows,
                    max_bytes,
                    scope,
                    session: grant.session.clone(),
                    grant_revision: grant.revision.clone(),
                };
                let call_res = catch_unwind(AssertUnwindSafe(|| {
                    self.handler.call(&op.name, &canon, &ctx)
                }));
                match call_res {
                    Ok(Ok(out)) => {
                        match validate_operation_output(op, &out, max_rows, max_bytes, deadline) {
                            Ok(charged_bytes) => {
                                let _ = budget.settle(reservation, out.rows, charged_bytes);
                                out.value
                            }
                            Err(code) => error_payload(code, None),
                        }
                    }
                    Ok(Err(e)) => {
                        match e.settlement {
                            Settlement::Done { rows, bytes } => {
                                let _ = budget.settle(reservation, rows, bytes);
                            }
                            Settlement::PendingUntil(until) => {
                                self.direct_capacity.hold_until(until);
                            }
                            Settlement::Unknown => {
                                self.direct_capacity.hold_forever();
                            }
                        }
                        error_payload(sanitize_handler_code(&e.code), None)
                    }
                    Err(_) => {
                        self.direct_capacity.hold_forever();
                        error_payload("backend_error", None)
                    }
                }
            }
            Kind::Action => {
                let mut clean_args = raw_args.clone();
                let op_val = clean_args.remove("operation");
                let mut wrapped = BTreeMap::new();
                wrapped.insert("action".into(), Raw::Str(op.name.clone()));
                wrapped.insert("arguments".into(), Raw::Obj(clean_args));
                if let Some(op_id) = op_val {
                    wrapped.insert("operation".into(), op_id);
                }
                self.execute_single_action_raw(grant, &wrapped).to_json()
            }
        }
    }

    /// Dispatch any advertised tool by name under `grant` using pre-parsed
    /// strict-ingress [`Raw`] arguments (preserving duplicate-key and raw
    /// numeric checks from wire bytes).
    pub fn call_tool_raw_with_grant(
        &self,
        grant: &Grant,
        name: &str,
        raw_args: &BTreeMap<String, Raw>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        let caps = self.capabilities_for_grant(grant);
        if caps.status && name == self.surface.tool_name("status") {
            if !raw_args.is_empty() {
                return Ok(error_payload("invalid_argument", None));
            }
            return Ok(self.status_with_grant(grant));
        }
        if caps.codeact_read && name == self.surface.tool_name("read") {
            let mut decoded = Map::with_capacity(raw_args.len());
            for (k, v) in raw_args {
                match raw_to_json(v) {
                    Ok(val) => {
                        decoded.insert(k.clone(), val);
                    }
                    Err(code) => return Ok(error_payload(code, None)),
                }
            }
            return Ok(self.read_with_grant(grant, &decoded, cancel));
        }
        if caps.execute() && name == self.surface.tool_name("execute") {
            return Ok(self.execute_raw_with_grant(grant, raw_args, cancel));
        }
        if caps.receipt && name == self.surface.tool_name("receipt") {
            let mut decoded = Map::with_capacity(raw_args.len());
            for (k, v) in raw_args {
                match raw_to_json(v) {
                    Ok(val) => {
                        decoded.insert(k.clone(), val);
                    }
                    Err(code) => return Ok(error_payload(code, None)),
                }
            }
            return Ok(self.receipt_with_grant(grant, &decoded));
        }
        if let Some(op) = self.find_direct_tool_for_caps(&caps, name) {
            return Ok(self.execute_direct_tool_raw(grant, op, raw_args));
        }
        Err("unknown_tool")
    }

    /// Dispatch any advertised tool by name under `grant`.
    pub fn call_tool_with_grant(
        &self,
        grant: &Grant,
        name: &str,
        args: &Map<String, Value>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        let raw_bytes = match serde_json::to_vec(&Value::Object(args.clone())) {
            Ok(b) => b,
            Err(_) => return Ok(error_payload("invalid_argument", None)),
        };
        let raw_args = match parse_raw_json(&raw_bytes) {
            Ok(Raw::Obj(m)) => m,
            Ok(_) => return Ok(error_payload("invalid_argument", None)),
            Err(e) => return Ok(error_payload(e.code, None)),
        };
        self.call_tool_raw_with_grant(grant, name, &raw_args, cancel)
    }
}

/// Transport-neutral synchronous core of the Blitz lean read profile
/// (backwards-compatible wrapper over [`BlitzService`]).
#[cfg(feature = "sandbox")]
#[derive(Clone)]
pub struct ReadService {
    inner: BlitzService,
}

#[cfg(feature = "sandbox")]
impl ReadService {
    pub fn new(
        manifest: Manifest,
        runtime: Runtime,
        handler: Arc<dyn Handler>,
        limits: RunLimits,
        grants: Arc<dyn GrantProvider>,
    ) -> Self {
        Self {
            inner: BlitzService::builder(
                manifest,
                RuntimeBackend::single(runtime),
                handler,
                limits,
                grants,
            )
            .build(),
        }
    }

    pub fn manifest(&self) -> &Manifest {
        self.inner.manifest()
    }

    pub fn status(&self) -> Value {
        self.inner.status()
    }

    pub fn status_with_grant(&self, grant: &Grant) -> Value {
        status_payload(self.inner.manifest(), grant)
    }

    pub fn help(&self, topic: &str) -> Value {
        self.inner.help(topic)
    }

    pub fn read_sync_with_grant(
        &self,
        grant: &Grant,
        args: &Map<String, Value>,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        self.inner.read_with_grant(grant, args, cancel)
    }
}

/// `status` payload for one resolved grant (read-only profile).
pub fn status_payload(manifest: &Manifest, grant: &Grant) -> Value {
    status_payload_full(manifest, grant, false, false, false)
}

/// `status` payload with full feature flags.
pub fn status_payload_full(
    manifest: &Manifest,
    grant: &Grant,
    execute: bool,
    staged_writes: bool,
    receipts: bool,
) -> Value {
    let mode = if execute && !grant.scopes.is_empty() {
        "read_execute"
    } else {
        "read"
    };
    let mut features = json!({"read": true, "execute": execute});
    if staged_writes {
        features["staged_writes"] = json!(true);
    }
    if receipts {
        features["receipts"] = json!(true);
    }
    json!({
        "server_revision": manifest.server_revision,
        "help_revision": manifest.revision,
        "features": features,
        "grant": {"mode": mode, "revision": grant.revision, "scopes": grant.scopes},
    })
}

#[cfg(feature = "rmcp")]
pub struct BlitzServer {
    service: BlitzService,
}

#[cfg(feature = "rmcp")]
impl BlitzServer {
    #[cfg(feature = "sandbox")]
    pub fn new(
        manifest: Manifest,
        runtime: Runtime,
        handler: Arc<dyn Handler>,
        limits: RunLimits,
        grants: Arc<dyn GrantProvider>,
    ) -> Self {
        Self {
            service: BlitzService::builder(
                manifest,
                RuntimeBackend::single(runtime),
                handler,
                limits,
                grants,
            )
            .build(),
        }
    }

    pub fn from_service(service: BlitzService) -> Self {
        Self { service }
    }

    pub fn service(&self) -> &BlitzService {
        &self.service
    }

    pub fn status(&self) -> Value {
        self.service.status()
    }

    pub async fn read(&self, args: &Map<String, Value>) -> Value {
        let args = args.clone();
        let service = self.service.clone();
        let grant = service.grants.current();
        tokio::task::spawn_blocking(move || service.read_with_grant(&grant, &args, None))
            .await
            .unwrap_or_else(|_| error_payload("runtime_unavailable", None))
    }

    pub async fn execute(&self, args: &Map<String, Value>) -> Value {
        let args = args.clone();
        let service = self.service.clone();
        let grant = service.grants.current();
        tokio::task::spawn_blocking(move || service.execute_with_grant(&grant, &args, None))
            .await
            .unwrap_or_else(|_| {
                ExecuteOutcome::Rejected {
                    error: write_error_from_code("runtime_unavailable"),
                    receipt: None,
                }
                .to_json()
            })
    }

    pub fn receipt(&self, args: &Map<String, Value>) -> Value {
        let grant = self.service.grants.current();
        self.service.receipt_with_grant(&grant, args)
    }
}

#[cfg(feature = "rmcp")]
fn result(v: Value) -> CallToolResponse {
    let is_err = v.get("error").is_some()
        || matches!(
            v.get("outcome").and_then(Value::as_str),
            Some("rejected" | "unknown")
        );
    if is_err {
        CallToolResult::structured_error(v).into()
    } else {
        CallToolResult::structured(v).into()
    }
}

#[cfg(feature = "rmcp")]
impl ServerHandler for BlitzServer {
    fn get_info(&self) -> ServerConfig {
        let caps = if !self.service.resources_json().is_empty() {
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build()
        } else {
            ServerCapabilities::builder().enable_tools().build()
        };
        let mut info = ServerConfig::new(caps);
        info.protocol_version = ProtocolVersion::LATEST;
        if let Some(inst) = self.service.instructions() {
            info.instructions = Some(inst.to_owned());
        }
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools: Vec<Tool> = self
            .service
            .tools_json()
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect();
        Ok(ListToolsResult {
            tools,
            ..Default::default()
        })
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let resources: Vec<Resource> = self
            .service
            .resources_json()
            .into_iter()
            .filter_map(|v| {
                let uri = v.get("uri")?.as_str()?.to_owned();
                let name = v.get("name")?.as_str()?.to_owned();
                let mut res = Resource::new(uri, name);
                res.description = v
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                res.mime_type = v.get("mimeType").and_then(Value::as_str).map(str::to_owned);
                Some(res)
            })
            .collect();
        Ok(ListResourcesResult {
            resources,
            ..Default::default()
        })
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let Some(v) = self.service.read_resource(&request.uri) else {
            return Err(ErrorData::invalid_params("unknown resource", None));
        };
        let text = v["contents"][0]["text"].as_str().unwrap_or("").to_owned();
        Ok(ReadResourceResult::new(vec![ResourceContents::text(text, request.uri)]).into())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.clone().unwrap_or_default();
        let name = request.name.to_string();
        let service = self.service.clone();
        let grant = service.grants.current();
        let out = tokio::task::spawn_blocking(move || {
            service.call_tool_with_grant(&grant, &name, &args, None)
        })
        .await
        .map_err(|_| ErrorData::internal_error("runtime_unavailable", None))?;
        match out {
            Ok(v) => Ok(result(v)),
            Err("unknown_tool") => Err(ErrorData::invalid_params("unknown tool", None)),
            Err(other) => Err(ErrorData::invalid_params(other, None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::RwLock;

    struct Live(RwLock<Grant>);

    impl GrantProvider for Live {
        fn current(&self) -> Grant {
            self.0.read().unwrap().clone()
        }
    }

    fn grant(revision: &str, scopes: &[&str]) -> Grant {
        Grant {
            session: "s".into(),
            revision: revision.into(),
            scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn status_follows_the_current_grant_revision() {
        let manifest = blitz_manifest::parse(
            br#"{"manifest_version":"1","server":{"name":"test","revision":"1"},"operations":[]}"#,
        )
        .unwrap();
        let live = Live(RwLock::new(grant("1", &["tenant:A"])));
        let s = status_payload(&manifest, &live.current());
        assert_eq!(s["grant"]["revision"], "1");
        assert_eq!(s["grant"]["scopes"], json!(["tenant:A"]));
        *live.0.write().unwrap() = grant("2", &["tenant:B"]);
        let s2 = status_payload(&manifest, &live.current());
        assert_eq!(s2["grant"]["revision"], "2");
        assert_eq!(s2["grant"]["scopes"], json!(["tenant:B"]));
    }

    #[test]
    fn help_selector_accepts_the_longest_operation_name() {
        let segment = "x".repeat(32);
        let name = [segment.as_str(); 4].join(".");
        let args = json!({"help": name});
        assert!(matches!(
            parse_read_args(args.as_object().unwrap(), false, 60000),
            ParsedRead::Help(topic) if topic == name
        ));
    }

    #[cfg(feature = "preview")]
    #[test]
    fn exact_help_recognizes_nested_namespace_boundaries() {
        let manifest = blitz_manifest::parse(
            br#"{
            "manifest_version": "1",
            "server": {"name": "test", "revision": "1"},
            "operations": [{
                "name": "queue.items.list", "kind": "read", "summary": "List items.",
                "input": {"type": "object"}, "output": {"type": "object"},
                "numeric": {}, "scope": {"resource": "items"},
                "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 100}
            }]
        }"#,
        )
        .unwrap();
        assert!(exact_operation_help(&manifest, "queue", "queue.items").is_none());
        assert_eq!(
            exact_operation_help(&manifest, "queue", "queue.item").unwrap()["error"]["code"],
            "invalid_help"
        );
        assert_eq!(
            exact_operation_help(&manifest, "queue", "queue.items.list").unwrap()["operation"],
            "queue.items.list"
        );
        assert_eq!(
            exact_operation_help(&manifest, "missing", "missing.list").unwrap(),
            error_payload("invalid_help", None)
        );
    }

    #[test]
    fn read_args_accept_module_and_reject_invalid_combinations() {
        let mut m = Map::new();
        m.insert("program".into(), json!("export default async () => 1;"));
        m.insert("format".into(), json!("module"));
        m.insert("timeout_ms".into(), json!(5000));
        assert!(matches!(
            parse_read_args(&m, false, 60_000),
            ParsedRead::Program {
                format: Format::Module,
                timeout_ms: Some(5000),
                ..
            }
        ));

        let mut code_alias = Map::new();
        code_alias.insert("code".into(), json!("return 1;"));
        assert!(matches!(
            parse_read_args(&code_alias, false, 60_000),
            ParsedRead::Error(_)
        ));
        assert!(matches!(
            parse_read_args(&code_alias, true, 60_000),
            ParsedRead::Program { .. }
        ));

        let mut bad = Map::new();
        bad.insert("help".into(), json!("index"));
        bad.insert("program".into(), json!("return 1;"));
        assert!(matches!(
            parse_read_args(&bad, false, 60_000),
            ParsedRead::Error(_)
        ));
    }
}
