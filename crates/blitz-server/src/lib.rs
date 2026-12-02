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
use std::io::{BufRead, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blitz_core::budget::RunBudget;
pub use blitz_core::dispatch::{
    CallContext, Capacity, Format, Grant, Handler, HandlerError, Outcome, Output, Refusal,
    RunLimits, Scope, Settlement, WriteSession, drop_json_iteratively, sanitize_handler_code,
};
use blitz_core::ingress::{Canon, Raw, parse as parse_raw_json, to_json};
pub use blitz_core::writes::{
    ClaimResult, ExecuteOutcome, FileReceiptStore, MemoryReceiptStore, OperationId, ReceiptRecord,
    ReceiptStatus, ReceiptStore, WriteError, operation_fingerprint, validate_domain,
};
use blitz_manifest::{Kind, Manifest, Operation};
#[cfg(feature = "sandbox")]
use blitz_sandbox::pool::RuntimePool;
#[cfg(feature = "sandbox")]
use blitz_sandbox::runtime::Runtime;
use serde_json::{Map, Value, json};

use crate::validate::{raw_to_json, validate_operation_output, validate_parsed_input};

#[cfg(feature = "rmcp")]
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, ProtocolVersion,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ServerCapabilities, ServerConfig, Tool,
};
#[cfg(feature = "rmcp")]
use rmcp::service::{
    RequestContext, RoleServer, RunningService, RxJsonRpcMessage, TxJsonRpcMessage,
};
#[cfg(feature = "rmcp")]
use rmcp::{ServerHandler, ServiceExt};

const STATUS_TOOL: &str = include_str!("../spec/status.json");
const READ_TOOL: &str = include_str!("../spec/read.json");
const EXECUTE_TOOL: &str = include_str!("../spec/execute.json");
const RECEIPT_TOOL: &str = include_str!("../spec/receipt.json");
const ERRORS: &str = include_str!("../spec/errors.json");
const MAX_PROGRAM: usize = 32 * 1024;
const MAX_HELP_TOPIC: usize = 131;
const HELP_RENDERER_VERSION: &str = "v2";
const MAX_CATALOG_CACHE_ENTRIES: usize = 64;
#[cfg(feature = "preview")]
const MAX_BATCH_SELECTORS: usize = 8;
#[cfg(feature = "preview")]
const MAX_SEARCH_HITS: usize = 8;
#[cfg(feature = "preview")]
const MAX_HELP_RESPONSE_BYTES: usize = 12 * 1024;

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
    /// replay, confirmation, or execution. Fail-closed by default: executors
    /// MUST explicitly authorize `(action, arguments, grant)` and return the
    /// narrowed scope, which is intersected with `grant.scopes` and carried
    /// into confirmation and execution.
    fn authorize(
        &self,
        _action: &str,
        _arguments: &Canon,
        _grant: &Grant,
        _deadline: Instant,
    ) -> Result<Scope, Refusal> {
        Err(Refusal::PermissionDenied)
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

/// Optional per-operation discovery authorization hook checked BEFORE matching,
/// counting, suggesting, or rendering on every discovery path (`help`, `sdk`,
/// `resources/read`, and `tools/list`). Fail-closed on panic.
pub type DiscoveryAuthorizer = Arc<dyn Fn(&Grant, &str) -> bool + Send + Sync>;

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
    /// Replay-safe or staged writes were configured with a non-durable
    /// [`ReceiptStore`] (e.g. `MemoryReceiptStore`) without explicit ephemeral opt-in.
    NonDurableReceiptStore,
    /// Writes claiming receipts were enabled while the `receipt` recovery tool
    /// was explicitly disabled.
    MissingReceiptRoute,
    /// A custom [`ReceiptResolver`] was configured alongside a [`ReceiptStore`],
    /// shadowing the store receiving commits.
    ShadowedReceiptStore,
    /// Composed staged-write sessions require a [`ReceiptStore`] for durable
    /// deduplication and recovery.
    StagedWritesRequireReceiptStore,
    /// Composed staged-write sessions require a live [`ReceiptAuthorizer`] so
    /// stored results can be safely disclosed on replay and receipt polling.
    StagedWritesRequireReceiptAuthorizer,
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
            Self::NonDurableReceiptStore => {
                write!(
                    f,
                    "replay-safe writes require a durable ReceiptStore (is_durable() == true) unless with_allow_ephemeral_receipts(true) is explicitly enabled"
                )
            }
            Self::MissingReceiptRoute => {
                write!(
                    f,
                    "writes with a ReceiptStore require the receipt recovery tool to remain enabled"
                )
            }
            Self::ShadowedReceiptStore => {
                write!(
                    f,
                    "custom ReceiptResolver cannot shadow an active ReceiptStore"
                )
            }
            Self::StagedWritesRequireReceiptStore => {
                write!(
                    f,
                    "composed staged-write sessions require a configured ReceiptStore and enabled receipt recovery route"
                )
            }
            Self::StagedWritesRequireReceiptAuthorizer => {
                write!(
                    f,
                    "composed staged-write sessions require a live ReceiptAuthorizer for stored-result disclosure"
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
                    if catch_unwind(AssertUnwindSafe(|| {
                        session.abort("runtime_unavailable");
                    }))
                    .is_ok()
                    {
                        Outcome::Error {
                            code: "runtime_unavailable".into(),
                            path: None,
                        }
                    } else {
                        Outcome::Unknown {
                            code: "outcome_unknown".into(),
                        }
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
    max_help_len: usize,
) -> ParsedRead<'a> {
    let is_present = |k: &str| args.get(k).is_some_and(|v| !v.is_null());
    let has_help = is_present("help");
    let has_program = is_present("program");
    let has_code = accept_code_alias && is_present("code");
    let prog_key = if has_program {
        Some("program")
    } else if has_code {
        Some("code")
    } else {
        None
    };
    if has_program && has_code {
        return ParsedRead::Error(error_payload("invalid_argument", Some("/program")));
    }
    if has_help == prog_key.is_some() {
        return ParsedRead::Error(error_payload("invalid_argument", None));
    }
    if has_help {
        // Allow explicit `null` on inactive strict-mode fields; reject any non-null extra field
        // or unknown key.
        for (k, v) in args {
            if k == "help" {
                continue;
            }
            let allowed_inactive =
                matches!(k.as_str(), "program" | "language" | "format" | "timeout_ms")
                    || (accept_code_alias && k == "code");
            if !allowed_inactive || !v.is_null() {
                return ParsedRead::Error(error_payload("invalid_argument", None));
            }
        }
        return match args.get("help").and_then(Value::as_str) {
            Some(t) if !t.is_empty() && t.len() <= max_help_len => ParsedRead::Help(t),
            _ => ParsedRead::Error(error_payload("invalid_help", None)),
        };
    }
    let pk = prog_key.expect("checked Some above");
    for (k, v) in args {
        if k == pk || matches!(k.as_str(), "language" | "format" | "timeout_ms") {
            continue;
        }
        let allowed_inactive =
            k == "help" || (accept_code_alias && (k == "code" || k == "program"));
        if !allowed_inactive || !v.is_null() {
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
        None | Some(Value::Null) => "ts",
        Some(v) => match v.as_str() {
            Some(l @ ("ts" | "js")) => l,
            _ => return ParsedRead::Error(error_payload("invalid_argument", Some("/language"))),
        },
    };
    let format = match args.get("format") {
        None | Some(Value::Null) => Format::Body,
        Some(v) => match v.as_str().and_then(Format::parse) {
            Some(f) => f,
            None => return ParsedRead::Error(error_payload("invalid_argument", Some("/format"))),
        },
    };
    let timeout_ms = match args.get("timeout_ms") {
        None | Some(Value::Null) => None,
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
        Outcome::Unknown { code } | Outcome::CommittedResultOmitted { code } => {
            error_payload(&code, None)
        }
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

/// Cached help & SDK rendering for one authorized operation subset.
struct CachedCatalog {
    #[cfg(any(feature = "preview", feature = "sandbox"))]
    manifest: Manifest,
    help: Value,
    sdk: String,
}

fn build_catalog(manifest: Manifest, exact_help: bool) -> CachedCatalog {
    let mut help = blitz_manifest::help(&manifest);
    if exact_help && let Some(index) = help["index"].as_array_mut() {
        for entry in index.iter_mut().filter(|entry| entry.get("help").is_some()) {
            if let Some(topic) = entry["topic"].as_str() {
                entry["help"] = json!(format!("{topic}."));
            }
        }
    }
    let sdk = blitz_manifest::sdk_document(&manifest);
    CachedCatalog {
        #[cfg(any(feature = "preview", feature = "sandbox"))]
        manifest,
        help,
        sdk,
    }
}

fn inject_operation_into_schema(schema: &mut Value, required: bool) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };
    let is_object_schema = obj.get("type").and_then(Value::as_str) == Some("object")
        || obj.contains_key("properties")
        || obj.contains_key("additionalProperties");
    if is_object_schema {
        let props = obj.entry("properties").or_insert_with(|| json!({}));
        if let Some(pmap) = props.as_object_mut() {
            pmap.insert(
                "operation".into(),
                json!({"type": "string", "minLength": 1, "maxLength": 128}),
            );
        }
        if required {
            let req = obj.entry("required").or_insert_with(|| json!([]));
            if let Some(arr) = req.as_array_mut()
                && !arr.iter().any(|v| v.as_str() == Some("operation"))
            {
                arr.push(json!("operation"));
            }
        }
    }
    for kw in ["oneOf", "anyOf", "allOf"] {
        if let Some(Value::Array(branches)) = obj.get_mut(kw) {
            for branch in branches {
                inject_operation_into_schema(branch, required);
            }
        }
    }
}

fn schema_has_operation_property(schema: &Value) -> bool {
    let Some(obj) = schema.as_object() else {
        return false;
    };
    if obj
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|props| props.contains_key("operation"))
    {
        return true;
    }
    for kw in ["oneOf", "anyOf", "allOf"] {
        if let Some(Value::Array(branches)) = obj.get(kw)
            && branches.iter().any(schema_has_operation_property)
        {
            return true;
        }
    }
    false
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
    discovery_authorizer: Option<DiscoveryAuthorizer>,
    status_extender: Option<StatusExtender>,
    surface: SurfaceConfig,
    preset: Option<SurfacePreset>,
    expose_codeact_read: Option<bool>,
    expose_execute: Option<bool>,
    expose_receipt: Option<bool>,
    expose_status: Option<bool>,
    public_topics: Vec<String>,
    isolated_session_binding: bool,
    allow_ephemeral_receipts: bool,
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

    /// Filter every discovery path (`help`, `sdk`, `resources/read`, and
    /// `tools/list`) per operation against the caller's live [`Grant`].
    pub fn with_discovery_authorizer(mut self, authorizer: DiscoveryAuthorizer) -> Self {
        self.discovery_authorizer = Some(authorizer);
        self
    }

    /// Explicitly mark manifest topics as public so shared multi-tenant
    /// handshake instructions may list them safely without tenant leakage.
    pub fn with_public_topics<I, S>(mut self, topics: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.public_topics = topics.into_iter().map(Into::into).collect();
        self
    }

    /// Declare that this `BlitzService` instance is bound exclusively to one
    /// authenticated, immutable session grant (e.g. a dedicated stdio server),
    /// permitting grant-authorized topic hints in handshake `instructions`.
    pub fn with_isolated_session_binding(mut self, enabled: bool) -> Self {
        self.isolated_session_binding = enabled;
        self
    }

    /// Explicitly opt into a non-durable [`ReceiptStore`] (such as
    /// `MemoryReceiptStore`) for single-process demos, benchmarks, or tests.
    /// Production services MUST supply a durable store (`is_durable() == true`).
    pub fn with_allow_ephemeral_receipts(mut self, enabled: bool) -> Self {
        self.allow_ephemeral_receipts = enabled;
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
        if self.write_sessions.is_some() && self.receipt_store.is_none() {
            return Err(ConfigError::StagedWritesRequireReceiptStore);
        }
        if self.write_sessions.is_some() && self.receipt_authorizer.is_none() {
            return Err(ConfigError::StagedWritesRequireReceiptAuthorizer);
        }
        if self.receipt_store.is_some() && self.receipt_resolver.is_some() {
            return Err(ConfigError::ShadowedReceiptStore);
        }

        let has_replay_safe_action = self.manifest.operations.iter().any(|op| {
            op.kind == Kind::Action && op.guarantee.as_deref() == Some("idempotent_by_scoped_id")
        });
        let writes_active = self.action_executor.is_some() || self.write_sessions.is_some();
        if let Some(store) = &self.receipt_store {
            if writes_active && !expose_receipt {
                return Err(ConfigError::MissingReceiptRoute);
            }
            if !store.is_durable()
                && !self.allow_ephemeral_receipts
                && (has_replay_safe_action || self.write_sessions.is_some())
            {
                return Err(ConfigError::NonDurableReceiptStore);
            }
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
                if op.kind == Kind::Action && schema_has_operation_property(&op.input) {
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

        #[cfg(feature = "preview")]
        let exact_help = self.exact_help;
        #[cfg(not(feature = "preview"))]
        let exact_help = false;

        let effective_instructions =
            (self.help_hints && expose_codeact_read).then(|| self.help_instructions(exact_help));
        let receipt_resolver = self.receipt_resolver.or_else(|| {
            self.receipt_store
                .clone()
                .map(|s| Arc::new(StoreReceiptResolver(s)) as Arc<dyn ReceiptResolver>)
        });

        Ok(BlitzService {
            manifest: self.manifest,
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
            discovery_authorizer: self.discovery_authorizer,
            status_extender: self.status_extender,
            surface: self.surface,
            expose_codeact_read,
            expose_execute,
            expose_receipt,
            expose_status,
            effective_instructions,
            direct_capacity: Arc::new(Capacity::default()),
            catalog_cache: Arc::new(Mutex::new(BTreeMap::new())),
            claim_scopes: Arc::new(Mutex::new(BTreeMap::new())),
            #[cfg(feature = "preview")]
            exact_help: self.exact_help,
        })
    }

    pub fn build(self) -> BlitzService {
        self.try_build()
            .unwrap_or_else(|e| panic!("invalid BlitzService configuration: {e}"))
    }

    fn help_instructions(&self, exact_help: bool) -> String {
        const HINT_BUDGET: usize = 512;
        let read = self.surface.tool_name("read");

        // Determine safe handshake topic selectors:
        // - Isolated single-session binding: authorized topics for the session grant.
        // - Shared multi-tenant service: only explicitly declared `public_topics`.
        let mut safe_topics: Vec<String> = Vec::new();
        if self.isolated_session_binding {
            let grant = self.grants.current();
            let mut seen = std::collections::BTreeSet::new();
            for op in &self.manifest.operations {
                let allowed = match &self.discovery_authorizer {
                    Some(auth) => {
                        catch_unwind(AssertUnwindSafe(|| auth(&grant, &op.name))).unwrap_or(false)
                    }
                    None => true,
                };
                if !allowed {
                    continue;
                }
                let topic = op.name.split('.').next().unwrap_or_default();
                if matches!(topic, "index" | "all" | "sdk") {
                    if exact_help {
                        seen.insert(format!("{topic}."));
                    } else {
                        seen.insert(op.name.clone());
                    }
                } else {
                    seen.insert(topic.to_owned());
                }
            }
            safe_topics.extend(seen);
        } else if !self.public_topics.is_empty() {
            let manifest_topics: std::collections::BTreeSet<&str> = self
                .manifest
                .operations
                .iter()
                .map(|op| op.name.split('.').next().unwrap_or_default())
                .collect();
            let mut seen = std::collections::BTreeSet::new();
            for t in &self.public_topics {
                if manifest_topics.contains(t.as_str()) {
                    if matches!(t.as_str(), "index" | "all" | "sdk") {
                        if exact_help {
                            seen.insert(format!("{t}."));
                        }
                    } else {
                        seen.insert(t.clone());
                    }
                }
            }
            safe_topics.extend(seen);
        }

        let mut hints = if safe_topics.len() == 1 {
            let only = &safe_topics[0];
            format!(
                "Call {read} with help={only} once for TypeScript signatures and action contracts. Reuse help by revision."
            )
        } else if !safe_topics.is_empty() {
            let list = safe_topics.join(", ");
            let base = if exact_help {
                format!(
                    "Topics: {list}. Call {read} with help=<topic>, help=a,b (batch), help=<namespace.operation>, or help=search:<term>. Reuse help by revision."
                )
            } else {
                format!(
                    "Topics: {list}. Call {read} with help=<topic> for TypeScript signatures. Reuse help by revision."
                )
            };
            if base.len() <= HINT_BUDGET {
                base
            } else {
                format!(
                    "Use {read} with help=index for topic names, then help=<topic> for TypeScript signatures. Reuse help by revision."
                )
            }
        } else {
            let mut base = format!(
                "Use {read} with help=index for topic names, then help=<topic> for TypeScript signatures. Reuse help by revision."
            );
            let exact_hint = if exact_help {
                " Use help=<namespace.operation> for one signature or action contract."
            } else {
                ""
            };
            if base.len() + exact_hint.len() > HINT_BUDGET {
                base = "Use the read tool with help=index for topic names, then help=<topic> for TypeScript signatures. Reuse help by revision.".into();
            }
            base.push_str(exact_hint);
            base
        };

        // Only include direct-shortcut pointers in handshake hints on an isolated
        // single-session binding. Shared multi-tenant services list only explicit
        // `public_topics` above and never enumerate sibling operations or shortcuts.
        if self.surface.expose_direct_tools && self.isolated_session_binding {
            let grant = self.grants.current();
            let mut shortcuts: Vec<_> = self
                .manifest
                .operations
                .iter()
                .filter_map(|op| {
                    let tool = op.direct_tool.as_ref()?;
                    let allowed = match &self.discovery_authorizer {
                        Some(auth) => catch_unwind(AssertUnwindSafe(|| auth(&grant, &op.name)))
                            .unwrap_or(false),
                        None => true,
                    };
                    (allowed && (op.kind == Kind::Read || self.action_executor.is_some()))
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

#[derive(Clone)]
enum ClaimTarget {
    Action { name: String, canon: Canon },
    StagedProgram,
}

#[derive(Clone)]
struct ClaimBinding {
    scopes: Vec<String>,
    target: ClaimTarget,
}

type ClaimScopeMap = BTreeMap<(String, String, String), ClaimBinding>;

/// Complete transport-neutral Blitz MCP service supporting direct tools,
/// CodeAct reads, single-action writes, composed staged-write transactions,
/// operation receipts, and SDK resources.
#[derive(Clone)]
pub struct BlitzService {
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
    discovery_authorizer: Option<DiscoveryAuthorizer>,
    status_extender: Option<StatusExtender>,
    surface: SurfaceConfig,
    expose_codeact_read: bool,
    expose_execute: bool,
    expose_receipt: bool,
    expose_status: bool,
    effective_instructions: Option<String>,
    direct_capacity: Arc<Capacity>,
    catalog_cache: Arc<Mutex<BTreeMap<String, Arc<CachedCatalog>>>>,
    /// Disclosed authorization scopes recorded when a write claim is admitted,
    /// keyed by `(session, domain, operation)` so narrowed grants cannot poll
    /// or replay previously authorized stored values.
    claim_scopes: Arc<Mutex<ClaimScopeMap>>,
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
            discovery_authorizer: None,
            status_extender: None,
            surface: SurfaceConfig::default(),
            preset: None,
            expose_codeact_read: None,
            expose_execute: None,
            expose_receipt: None,
            expose_status: None,
            public_topics: Vec::new(),
            isolated_session_binding: false,
            allow_ephemeral_receipts: false,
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
            discovery_authorizer: None,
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
            public_topics: Vec::new(),
            isolated_session_binding: false,
            allow_ephemeral_receipts: false,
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

    fn exact_help_enabled(&self) -> bool {
        #[cfg(feature = "preview")]
        {
            self.exact_help
        }
        #[cfg(not(feature = "preview"))]
        {
            false
        }
    }

    fn is_operation_discoverable(&self, grant: &Grant, op_name: &str) -> bool {
        match &self.discovery_authorizer {
            Some(auth) => catch_unwind(AssertUnwindSafe(|| auth(grant, op_name))).unwrap_or(false),
            None => true,
        }
    }

    fn authorized_catalog(&self, grant: &Grant) -> Arc<CachedCatalog> {
        let exact_help = self.exact_help_enabled();
        let (view_key, allowed_indices) = if self.discovery_authorizer.is_none() {
            (
                format!(
                    "{}:{}:{}:all",
                    self.manifest.revision, HELP_RENDERER_VERSION, exact_help
                ),
                None,
            )
        } else {
            let mut indices = Vec::new();
            let mut sig = String::new();
            for (i, op) in self.manifest.operations.iter().enumerate() {
                if self.is_operation_discoverable(grant, &op.name) {
                    if !sig.is_empty() {
                        sig.push(',');
                    }
                    sig.push_str(&i.to_string());
                    indices.push(i);
                }
            }
            (
                format!(
                    "{}:{}:{}:{}",
                    self.manifest.revision, HELP_RENDERER_VERSION, exact_help, sig
                ),
                Some(indices),
            )
        };

        if let Ok(cache) = self.catalog_cache.lock()
            && let Some(hit) = cache.get(&view_key)
        {
            return hit.clone();
        }

        let filtered_manifest = match allowed_indices {
            None => self.manifest.clone(),
            Some(indices) => {
                let mut m = self.manifest.clone();
                let view_digest = operation_fingerprint(
                    "catalog",
                    None,
                    HELP_RENDERER_VERSION,
                    &self.manifest.revision,
                    view_key.as_bytes(),
                );
                m.revision = format!("{}:{}", self.manifest.revision, &view_digest[..12]);
                m.operations = indices
                    .into_iter()
                    .map(|i| self.manifest.operations[i].clone())
                    .collect();
                m
            }
        };
        let built = Arc::new(build_catalog(filtered_manifest, exact_help));
        if let Ok(mut cache) = self.catalog_cache.lock() {
            if cache.len() >= MAX_CATALOG_CACHE_ENTRIES
                && !cache.contains_key(&view_key)
                && let Some(first_key) = cache.keys().next().cloned()
            {
                cache.remove(&first_key);
            }
            cache.insert(view_key, built.clone());
        }
        built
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
                if !self.is_operation_discoverable(grant, &op.name) {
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
                    && self.receipt_store.as_ref().is_some_and(|s| s.is_durable());
                let require_operation = op.guarantee.as_deref() == Some("idempotent_by_scoped_id");
                inject_operation_into_schema(&mut schema, require_operation);
                if let Some(domain) = op.action.as_ref().and_then(|a| a.domain.as_deref())
                    && !desc.contains(domain)
                {
                    desc.push_str(&format!(" Receipt domain: {domain}."));
                }
                (execute_envelope_output_schema.clone(), replay_safe)
            } else {
                (op.output.clone(), dt.idempotent)
            };
            let mut tool_def = json!({
                "name": dt.name,
                "description": desc,
                "inputSchema": schema,
                "annotations": {
                    "readOnlyHint": op.kind == Kind::Read,
                    "destructiveHint": if op.kind == Kind::Action { true } else { dt.destructive },
                    "idempotentHint": idempotent_hint,
                    "openWorldHint": op.action.as_ref().is_some_and(|a| a.external_effects),
                },
            });
            // MCP 2025-11-25 requires outputSchema root type to be "object" when present.
            if output_schema.get("type").and_then(Value::as_str) == Some("object") {
                tool_def["outputSchema"] = output_schema;
            }
            out.push(tool_def);
        }

        if caps.status {
            let mut status: Value = serde_json::from_str(STATUS_TOOL).expect("status.json parses");
            status["name"] = json!(self.surface.tool_name("status"));
            out.push(status);
        }

        if caps.codeact_read {
            let mut read: Value = serde_json::from_str(READ_TOOL).expect("read.json parses");
            read["name"] = json!(self.surface.tool_name("read"));
            let exact_help = self.exact_help_enabled();
            let max_help_len = if exact_help { 256 } else { MAX_HELP_TOPIC };
            let mut prog_props = Map::new();
            prog_props.insert(
                "program".into(),
                json!({"type": "string", "maxLength": MAX_PROGRAM}),
            );
            if self.surface.accept_code_alias {
                prog_props.insert(
                    "code".into(),
                    json!({"type": "string", "maxLength": MAX_PROGRAM}),
                );
            }
            prog_props.insert("language".into(), json!({"enum": ["ts", "js"]}));
            prog_props.insert("format".into(), json!({"enum": ["body", "module"]}));
            prog_props.insert(
                "timeout_ms".into(),
                json!({
                    "type": "integer",
                    "minimum": 1,
                    "maximum": self.surface.max_timeout_ms.min(60_000),
                }),
            );
            let mut prog_branch = json!({
                "properties": Value::Object(prog_props),
                "additionalProperties": false,
            });
            if self.surface.accept_code_alias {
                prog_branch["anyOf"] = json!([{"required": ["program"]}, {"required": ["code"]}]);
                prog_branch["not"] = json!({"required": ["program", "code"]});
            } else {
                prog_branch["required"] = json!(["program"]);
            }
            let help_branch = json!({
                "required": ["help"],
                "properties": {
                    "help": {"type": "string", "maxLength": max_help_len}
                },
                "additionalProperties": false,
            });
            read["inputSchema"] = json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "oneOf": [prog_branch, help_branch],
            });
            if exact_help && let Some(branches) = read["outputSchema"]["oneOf"].as_array_mut() {
                for branch in branches {
                    if let Some(matched) = branch.pointer_mut("/properties/matched") {
                        *matched = json!({"enum": ["topic", "operation", "batch", "search"]});
                    }
                }
            }
            out.push(read);
        }

        if caps.execute() {
            let mut exec: Value = serde_json::from_str(EXECUTE_TOOL).expect("execute.json parses");
            exec["name"] = json!(self.surface.tool_name("execute"));
            let mut branches = Vec::new();
            if caps.execute_action {
                branches.push(json!({
                    "required": ["action", "arguments"],
                    "properties": {
                        "action": {"type": "string", "pattern": "^[a-z][a-z0-9_.]{0,63}$"},
                        "arguments": {"type": "object"},
                        "operation": {"type": "string", "minLength": 1, "maxLength": 128}
                    },
                    "additionalProperties": false,
                }));
            }
            if caps.execute_program {
                let mut prog_props = Map::new();
                prog_props.insert(
                    "program".into(),
                    json!({"type": "string", "maxLength": MAX_PROGRAM}),
                );
                if self.surface.accept_code_alias {
                    prog_props.insert(
                        "code".into(),
                        json!({"type": "string", "maxLength": MAX_PROGRAM}),
                    );
                }
                prog_props.insert(
                    "operation".into(),
                    json!({"type": "string", "minLength": 1, "maxLength": 128}),
                );
                prog_props.insert("language".into(), json!({"enum": ["ts", "js"]}));
                prog_props.insert("format".into(), json!({"enum": ["body", "module"]}));
                prog_props.insert(
                    "timeout_ms".into(),
                    json!({
                        "type": "integer",
                        "minimum": 1,
                        "maximum": self.surface.max_timeout_ms.min(60_000),
                    }),
                );
                let mut prog_branch = json!({
                    "required": if self.surface.accept_code_alias {
                        json!(["operation"])
                    } else {
                        json!(["program", "operation"])
                    },
                    "properties": Value::Object(prog_props),
                    "additionalProperties": false,
                });
                if self.surface.accept_code_alias {
                    prog_branch["anyOf"] =
                        json!([{"required": ["program"]}, {"required": ["code"]}]);
                    prog_branch["not"] = json!({"required": ["program", "code"]});
                }
                branches.push(prog_branch);
            }
            if branches.len() == 1 {
                let mut single = branches.remove(0);
                single["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
                single["type"] = json!("object");
                exec["inputSchema"] = single;
            } else {
                exec["inputSchema"] = json!({
                    "$schema": "https://json-schema.org/draft/2020-12/schema",
                    "type": "object",
                    "oneOf": branches,
                });
            }
            let durable_store = self.receipt_store.as_ref().is_some_and(|s| s.is_durable());
            let all_actions_idempotent = self
                .manifest
                .operations
                .iter()
                .filter(|op| op.kind == Kind::Action)
                .all(|op| op.guarantee.as_deref() == Some("idempotent_by_scoped_id"));
            let exec_idempotent = durable_store && (!caps.execute_action || all_actions_idempotent);
            exec["annotations"]["idempotentHint"] = json!(exec_idempotent);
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

    /// Read one resource via `resources/read` under the current grant.
    pub fn read_resource(&self, uri: &str) -> Option<Value> {
        let grant = self.grants.current();
        self.read_resource_with_grant(&grant, uri)
    }

    /// Read one resource via `resources/read`, filtered to operations
    /// authorized for `grant`.
    pub fn read_resource_with_grant(&self, grant: &Grant, uri: &str) -> Option<Value> {
        let expected = self.surface.sdk_resource_uri.as_deref()?;
        if uri != expected {
            return None;
        }
        let catalog = self.authorized_catalog(grant);
        Some(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "text/typescript",
                "text": catalog.sdk,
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
        if self.discovery_authorizer.is_some() {
            let catalog = self.authorized_catalog(grant);
            base["help_revision"] = catalog.help["revision"].clone();
        }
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

    fn invalid_help_for_catalog(catalog: &CachedCatalog) -> Value {
        let mut error = error_payload("invalid_help", None);
        if let Some(index) = catalog.help["index"].as_array() {
            let mut topics: Vec<&str> = index
                .iter()
                .filter_map(|e| {
                    e.get("help")
                        .or_else(|| e.get("topic"))
                        .and_then(Value::as_str)
                })
                .collect();
            topics.sort_unstable();
            topics.dedup();
            if !topics.is_empty() {
                let mut hint = String::from("Use help:'index' to list topics. Try");
                let mut sep = " ";
                for t in topics.into_iter().take(3) {
                    if hint.len() + sep.len() + t.len() > 299 {
                        break;
                    }
                    hint.push_str(sep);
                    hint.push_str(t);
                    sep = ", ";
                }
                hint.push('.');
                error["error"]["hint"] = json!(hint);
            }
        }
        error
    }

    pub fn help(&self, topic: &str) -> Value {
        let grant = self.grants.current();
        self.help_with_grant(&grant, topic)
    }

    /// Resolve a `help` selector strictly within the operations authorized for `grant`.
    pub fn help_with_grant(&self, grant: &Grant, topic: &str) -> Value {
        let catalog = self.authorized_catalog(grant);
        if topic == "index" {
            return json!({
                "revision": catalog.help["revision"],
                "index": catalog.help["index"],
            });
        }
        if topic == "all" || topic == "sdk" {
            return json!({
                "revision": catalog.help["revision"],
                "sdk": catalog.sdk,
            });
        }

        #[cfg(feature = "preview")]
        let fits_wire_budget = |val: &Value| -> bool {
            // Measure exact serialized MCP JSON-RPC response envelope using worst-case
            // bounded request ID (256-byte string, JSON-escaped up to 514 bytes).
            let Ok(text) = serde_json::to_string(val) else {
                return false;
            };
            let envelope = json!({
                "jsonrpc": "2.0",
                "id": "",
                "result": {
                    "content": [{"type": "text", "text": text}],
                    "isError": false,
                    "structuredContent": val,
                }
            });
            let Ok(wire) = serde_json::to_vec(&envelope) else {
                return false;
            };
            // Reserve 1540 bytes for worst-case JSON-escaped 256-byte string ID (256 * 6 + 2 = 1538).
            wire.len().saturating_add(1540) <= MAX_HELP_RESPONSE_BYTES
        };

        #[cfg(feature = "preview")]
        if self.exact_help {
            if let Some(raw_query) = topic.strip_prefix("search:") {
                let (query_part, offset) = match raw_query.rsplit_once('@') {
                    Some((q, off_str)) => match off_str.parse::<usize>() {
                        Ok(off) => (q, off),
                        Err(_) => return Self::invalid_help_for_catalog(&catalog),
                    },
                    None => (raw_query, 0),
                };
                let q = query_part.trim().to_ascii_lowercase();
                if q.is_empty() {
                    return Self::invalid_help_for_catalog(&catalog);
                }
                let mut matched_ops: Vec<&Operation> = catalog
                    .manifest
                    .operations
                    .iter()
                    .filter(|op| {
                        op.name.to_ascii_lowercase().contains(&q)
                            || op.summary.to_ascii_lowercase().contains(&q)
                            || op
                                .direct_tool
                                .as_ref()
                                .is_some_and(|dt| dt.name.to_ascii_lowercase().contains(&q))
                    })
                    .collect();
                matched_ops.sort_by(|a, b| a.name.cmp(&b.name));
                let total_matches = matched_ops.len();
                let mut matches = Vec::new();
                for op in matched_ops.into_iter().skip(offset).take(MAX_SEARCH_HITS) {
                    let mut item = json!({
                        "operation": op.name,
                        "kind": match op.kind {
                            Kind::Read => "read",
                            Kind::Action => "action",
                        },
                        "summary": op.summary,
                    });
                    if let Some(dt) = &op.direct_tool {
                        item["direct_tool"] = json!(dt.name);
                    }
                    matches.push(item);
                    let probe = json!({
                        "revision": catalog.help["revision"],
                        "matched": "search",
                        "matches": matches,
                        "total_matches": total_matches,
                        "truncated": true,
                        "next_selector": format!("search:{q}@{}", offset + matches.len()),
                    });
                    if !fits_wire_budget(&probe) {
                        matches.pop();
                        break;
                    }
                }
                if matches.is_empty() && offset < total_matches {
                    return error_payload("result_too_large", None);
                }
                let next_offset = offset + matches.len();
                let truncated = next_offset < total_matches;
                let mut out = json!({
                    "revision": catalog.help["revision"],
                    "matched": "search",
                    "matches": matches,
                    "total_matches": total_matches,
                    "truncated": truncated,
                });
                if truncated {
                    out["next_selector"] = json!(format!("search:{q}@{next_offset}"));
                }
                return out;
            }

            if topic.contains(',') {
                let raw_selectors: Vec<&str> = topic.split(',').map(str::trim).collect();
                if raw_selectors.is_empty()
                    || raw_selectors.len() > MAX_BATCH_SELECTORS
                    || raw_selectors.iter().any(|s| {
                        s.is_empty()
                            || matches!(*s, "index" | "all" | "sdk")
                            || s.starts_with("search:")
                    })
                {
                    return Self::invalid_help_for_catalog(&catalog);
                }
                let mut unique = Vec::new();
                for sel in raw_selectors {
                    if !unique.contains(&sel) {
                        unique.push(sel);
                    }
                }
                let mut entries = Map::new();
                let mut remaining = Vec::new();
                for (pos, sel) in unique.iter().enumerate() {
                    let sel_lookup = sel.split('.').next().unwrap_or(sel);
                    let val = if let Some(exact) =
                        exact_operation_help(&catalog.manifest, sel_lookup, sel)
                    {
                        if exact.get("error").is_some() {
                            return exact;
                        }
                        exact
                    } else if let Some(entry) = catalog.help["topics"].get(sel_lookup) {
                        let mut result = entry.clone();
                        result["topic"] = json!(sel_lookup);
                        result["matched"] = json!("topic");
                        result
                    } else {
                        return Self::invalid_help_for_catalog(&catalog);
                    };
                    if !remaining.is_empty() {
                        remaining.push((*sel).to_owned());
                        continue;
                    }
                    entries.insert((*sel).to_owned(), val);
                    let rest_preview: Vec<String> =
                        unique[pos + 1..].iter().map(|s| (*s).to_owned()).collect();
                    let probe = json!({
                        "revision": catalog.help["revision"],
                        "matched": "batch",
                        "entries": Value::Object(entries.clone()),
                        "truncated": !rest_preview.is_empty(),
                        "remaining": rest_preview,
                    });
                    if !fits_wire_budget(&probe) {
                        entries.remove(*sel);
                        remaining.push((*sel).to_owned());
                    }
                }
                if entries.is_empty() && !remaining.is_empty() {
                    return error_payload("result_too_large", None);
                }
                return json!({
                    "revision": catalog.help["revision"],
                    "matched": "batch",
                    "entries": Value::Object(entries),
                    "truncated": !remaining.is_empty(),
                    "remaining": remaining,
                });
            }
        }

        let lookup = topic.split('.').next().unwrap_or(topic);
        #[cfg(feature = "preview")]
        if self.exact_help
            && let Some(result) = exact_operation_help(&catalog.manifest, lookup, topic)
        {
            if !fits_wire_budget(&result) {
                return error_payload("result_too_large", None);
            }
            return result;
        }
        match catalog.help["topics"].get(lookup) {
            Some(entry) => {
                let mut result = entry.clone();
                result["revision"] = catalog.help["revision"].clone();
                result["topic"] = json!(lookup);
                #[cfg(feature = "preview")]
                if self.exact_help {
                    result["matched"] = json!("topic");
                    if !fits_wire_budget(&result) {
                        return error_payload("result_too_large", None);
                    }
                }
                result
            }
            None => Self::invalid_help_for_catalog(&catalog),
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
        let max_help_len = if self.exact_help_enabled() {
            256
        } else {
            MAX_HELP_TOPIC
        };
        match parse_read_args(
            args,
            self.surface.accept_code_alias,
            self.surface.max_timeout_ms,
            max_help_len,
        ) {
            ParsedRead::Error(err) => err,
            ParsedRead::Help(topic) => self.help_with_grant(grant, topic),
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
                    let catalog = self.authorized_catalog(grant);
                    let outcome = runtime.run_read(
                        program,
                        language,
                        format,
                        &catalog.manifest,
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
        let is_present = |k: &str| raw_args.get(k).is_some_and(|v| !matches!(v, Raw::Null));
        let has_action = is_present("action");
        let has_program = is_present("program");
        let has_code = self.surface.accept_code_alias && is_present("code");
        if has_program && has_code {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            }
            .to_json();
        }
        let prog_key = if has_program {
            Some("program")
        } else if has_code {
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
        for (k, v) in args {
            if matches!(k.as_str(), "action" | "arguments" | "operation") {
                continue;
            }
            let allowed_inactive =
                matches!(k.as_str(), "program" | "language" | "format" | "timeout_ms")
                    || (self.surface.accept_code_alias && k == "code");
            if !allowed_inactive || !matches!(v, Raw::Null) {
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
            None | Some(Raw::Null) => None,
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

        let effective_grant = Grant {
            session: grant.session.clone(),
            revision: grant.revision.clone(),
            scopes: scope.scopes.clone(),
        };

        // Enforce confirmation gate before claiming or dispatching confirmed actions,
        // passing the narrowed effective grant.
        if op.action.as_ref().is_some_and(|a| a.requires_confirmation) {
            let confirm_res = catch_unwind(AssertUnwindSafe(|| {
                executor.confirm(action_name, &canon, &effective_grant, deadline)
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
                Ok(ClaimResult::Claimed(_)) => {
                    self.record_claim_binding(
                        &grant.session,
                        domain,
                        op_id,
                        ClaimBinding {
                            scopes: effective_grant.scopes.clone(),
                            target: ClaimTarget::Action {
                                name: action_name.to_owned(),
                                canon: canon.clone(),
                            },
                        },
                    );
                }
                Ok(ClaimResult::AlreadyCommitted(rec)) => {
                    if let Err(r) =
                        self.authorize_stored_result_disclosure(&effective_grant, op_id, domain)
                    {
                        return ExecuteOutcome::Rejected {
                            error: write_error_from_code(r.code()),
                            receipt: None,
                        };
                    }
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
                    if let Err(r) =
                        self.authorize_stored_result_disclosure(&effective_grant, op_id, domain)
                    {
                        return ExecuteOutcome::Rejected {
                            error: write_error_from_code(r.code()),
                            receipt: None,
                        };
                    }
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
                    if let Err(r) =
                        self.authorize_stored_result_disclosure(&effective_grant, op_id, domain)
                    {
                        return ExecuteOutcome::Rejected {
                            error: write_error_from_code(r.code()),
                            receipt: None,
                        };
                    }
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

        let raw_outcome = match catch_unwind(AssertUnwindSafe(|| {
            executor.execute(
                action_name,
                &canon,
                operation.as_ref(),
                &effective_grant,
                deadline,
            )
        })) {
            Ok(out) => out,
            Err(_) => ExecuteOutcome::Unknown {
                operation: operation.as_ref().map(|id| id.as_str().to_owned()),
                domain: domain.map(str::to_owned),
                error: write_error_from_code("outcome_unknown"),
            },
        };

        // Centralize Unknown normalization BEFORE the receipt-store branch so
        // adapter-supplied retryability or recovery identifiers can never leak.
        let outcome = match raw_outcome {
            ExecuteOutcome::Unknown { .. } => ExecuteOutcome::Unknown {
                operation: operation.as_ref().map(|id| id.as_str().to_owned()),
                domain: domain.map(str::to_owned),
                error: write_error_from_code("outcome_unknown"),
            },
            other => other,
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
                        Err(_) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: domain.map(str::to_owned),
                                error: write_error_from_code("outcome_unknown"),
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
                        Err(_) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: domain.map(str::to_owned),
                                error: write_error_from_code("outcome_unknown"),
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
            && args.get("program").is_some_and(|v| !v.is_null())
            && args.get("code").is_some_and(|v| !v.is_null())
        {
            return ExecuteOutcome::Rejected {
                error: write_error_from_code("invalid_argument"),
                receipt: None,
            }
            .to_json();
        }
        for (k, v) in args {
            if k == prog_key
                || matches!(
                    k.as_str(),
                    "operation" | "language" | "format" | "timeout_ms"
                )
            {
                continue;
            }
            let allowed_inactive = matches!(k.as_str(), "action" | "arguments")
                || (self.surface.accept_code_alias && (k == "program" || k == "code"));
            if !allowed_inactive || !v.is_null() {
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
            None | Some(Value::Null) => "ts",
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
            None | Some(Value::Null) => Format::Body,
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
        if let Some(v) = args.get("timeout_ms")
            && !v.is_null()
        {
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
                Ok(ClaimResult::Claimed(_)) => {
                    self.record_claim_binding(
                        &grant.session,
                        None,
                        &op_id,
                        ClaimBinding {
                            scopes: grant.scopes.clone(),
                            target: ClaimTarget::StagedProgram,
                        },
                    );
                }
                Ok(ClaimResult::AlreadyCommitted(rec)) => {
                    if let Err(r) = self.authorize_stored_result_disclosure(grant, &op_id, None) {
                        return ExecuteOutcome::Rejected {
                            error: write_error_from_code(r.code()),
                            receipt: None,
                        }
                        .to_json();
                    }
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
                    if let Err(r) = self.authorize_stored_result_disclosure(grant, &op_id, None) {
                        return ExecuteOutcome::Rejected {
                            error: write_error_from_code(r.code()),
                            receipt: None,
                        }
                        .to_json();
                    }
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
                    if let Err(r) = self.authorize_stored_result_disclosure(grant, &op_id, None) {
                        return ExecuteOutcome::Rejected {
                            error: write_error_from_code(r.code()),
                            receipt: None,
                        }
                        .to_json();
                    }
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
        let catalog = self.authorized_catalog(grant);
        #[cfg(feature = "sandbox")]
        let outcome = runtime.run_write(
            program,
            language,
            format,
            &catalog.manifest,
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
                        Err(_) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: None,
                                error: write_error_from_code("outcome_unknown"),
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
                        Err(_) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: None,
                                error: write_error_from_code("outcome_unknown"),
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
            Outcome::Unknown { .. } => ExecuteOutcome::Unknown {
                operation: Some(op_id.as_str().to_owned()),
                domain: None,
                error: write_error_from_code("outcome_unknown"),
            }
            .to_json(),
            Outcome::CommittedResultOmitted { code } => {
                // Commit succeeded on the backend, but the returned payload exceeded
                // `max_output`. Persist a bounded committed receipt noting omission so
                // receipt polling settles cleanly instead of staying pending forever.
                let summary = json!({
                    "committed": true,
                    "result_omitted": true,
                    "code": code,
                });
                let rec = match &self.receipt_store {
                    Some(s) => match s.commit(&grant.session, None, &op_id, summary.clone()) {
                        Ok(r) => Some(r),
                        Err(_) => {
                            return ExecuteOutcome::Unknown {
                                operation: Some(op_id.as_str().to_owned()),
                                domain: None,
                                error: write_error_from_code("outcome_unknown"),
                            }
                            .to_json();
                        }
                    },
                    None => None,
                };
                ExecuteOutcome::Done {
                    value: summary,
                    receipt: rec,
                }
                .to_json()
            }
        }
    }

    fn record_claim_binding(
        &self,
        session: &str,
        domain: Option<&str>,
        op_id: &OperationId,
        binding: ClaimBinding,
    ) {
        if let Ok(mut guard) = self.claim_scopes.lock() {
            guard.insert(
                (
                    session.to_owned(),
                    domain.unwrap_or("").to_owned(),
                    op_id.as_str().to_owned(),
                ),
                binding,
            );
        }
    }

    /// Unified live disclosure policy enforced identically on both `receipt`
    /// polling and write replay (`AlreadyCommitted` / `AlreadyAborted` / `InFlight`).
    fn authorize_stored_result_disclosure(
        &self,
        grant: &Grant,
        op_id: &OperationId,
        domain: Option<&str>,
    ) -> Result<(), Refusal> {
        if grant.scopes.is_empty() {
            return Err(Refusal::PermissionDenied);
        }
        if let Some(auth) = &self.receipt_authorizer {
            match catch_unwind(AssertUnwindSafe(|| auth(grant, op_id, domain))) {
                Ok(Ok(())) => {}
                Ok(Err(r)) => return Err(r),
                Err(_) => return Err(Refusal::PermissionDenied),
            }
        }
        let key = (
            grant.session.clone(),
            domain.unwrap_or("").to_owned(),
            op_id.as_str().to_owned(),
        );
        let recorded = self
            .claim_scopes
            .lock()
            .ok()
            .and_then(|guard| guard.get(&key).cloned());
        match recorded {
            Some(binding) => {
                if binding.scopes.is_empty()
                    || !binding.scopes.iter().all(|req| grant.scopes.contains(req))
                {
                    return Err(Refusal::PermissionDenied);
                }
                match &binding.target {
                    ClaimTarget::Action { name, canon } => {
                        let Some(executor) = &self.action_executor else {
                            return Err(Refusal::PermissionDenied);
                        };
                        let deadline = Instant::now() + self.limits.timeout;
                        let live_scope = match catch_unwind(AssertUnwindSafe(|| {
                            executor.authorize(name, canon, grant, deadline)
                        })) {
                            Ok(Ok(s)) => s,
                            Ok(Err(r)) => return Err(r),
                            Err(_) => return Err(Refusal::PermissionDenied),
                        };
                        let intersected: Vec<String> = live_scope
                            .scopes
                            .into_iter()
                            .filter(|s| grant.scopes.contains(s))
                            .collect();
                        if intersected.is_empty()
                            || !binding.scopes.iter().all(|req| intersected.contains(req))
                        {
                            return Err(Refusal::PermissionDenied);
                        }
                        Ok(())
                    }
                    ClaimTarget::StagedProgram => {
                        // Staged programs can mutate multiple backend targets whose
                        // entity-level grants cannot be re-checked without a live
                        // `receipt_authorizer`; fail closed if none is configured.
                        if self.receipt_authorizer.is_some() {
                            Ok(())
                        } else {
                            Err(Refusal::PermissionDenied)
                        }
                    }
                }
            }
            None => {
                // Across process restarts (no in-memory claim binding), require an
                // explicit live `receipt_authorizer`.
                if self.receipt_authorizer.is_some() {
                    Ok(())
                } else {
                    Err(Refusal::PermissionDenied)
                }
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
        // Authorize BEFORE resolving stored receipt state so unauthorized or
        // target-revoked callers cannot distinguish existing vs absent operation IDs.
        if let Err(r) = self.authorize_stored_result_disclosure(grant, &op_id, domain) {
            return error_payload(r.code(), None);
        }
        let resolved = resolver.resolve(grant, &op_id, domain);
        resolved.to_json()
    }

    fn execute_direct_tool_raw(
        &self,
        grant: &Grant,
        op: &Operation,
        raw_args: &BTreeMap<String, Raw>,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        if grant.scopes.is_empty() {
            return error_payload("permission_denied", None);
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return error_payload("deadline_exceeded", None);
        }
        match op.kind {
            Kind::Read => {
                if self.limits.calls == 0 || self.limits.rows == 0 || self.limits.bytes == 0 {
                    return error_payload("budget_exhausted", None);
                }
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
                if Instant::now() >= deadline || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return error_payload("deadline_exceeded", None);
                }

                let max_rows = op.budgets.max_rows.min(self.limits.rows);
                let max_bytes = op
                    .budgets
                    .max_bytes
                    .min(self.limits.bytes)
                    .min(self.limits.max_output as u64);
                let service_max_rows = self
                    .limits
                    .rows
                    .saturating_mul(blitz_core::dispatch::MAX_CONNECTIONS as u64);
                let service_max_bytes = self
                    .limits
                    .bytes
                    .saturating_mul(blitz_core::dispatch::MAX_CONNECTIONS as u64);
                if !self.direct_capacity.try_reserve_budget(
                    max_rows,
                    max_bytes,
                    service_max_rows,
                    service_max_bytes,
                ) {
                    return error_payload("capacity", None);
                }
                struct SharedBudgetGuard {
                    cap: Arc<Capacity>,
                    rows: u64,
                    bytes: u64,
                    hold: bool,
                }
                impl Drop for SharedBudgetGuard {
                    fn drop(&mut self) {
                        if !self.hold {
                            self.cap.release_budget(self.rows, self.bytes);
                        }
                    }
                }
                let mut shared_guard = SharedBudgetGuard {
                    cap: self.direct_capacity.clone(),
                    rows: max_rows,
                    bytes: max_bytes,
                    hold: false,
                };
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
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                            drop_json_iteratively(out.value);
                            return error_payload("deadline_exceeded", None);
                        }
                        match validate_operation_output(op, &out, max_rows, max_bytes, deadline) {
                            Ok(charged_bytes) => {
                                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                                    drop_json_iteratively(out.value);
                                    return error_payload("deadline_exceeded", None);
                                }
                                let _ = budget.settle(reservation, out.rows, charged_bytes);
                                out.value
                            }
                            Err(code) => {
                                drop_json_iteratively(out.value);
                                error_payload(code, None)
                            }
                        }
                    }
                    Ok(Err(e)) => {
                        match e.settlement {
                            Settlement::Done { rows, bytes } => {
                                let _ = budget.settle(reservation, rows, bytes);
                            }
                            Settlement::PendingUntil(until) => {
                                shared_guard.hold = true;
                                self.direct_capacity
                                    .hold_until_with_budget(until, max_rows, max_bytes);
                            }
                            Settlement::Unknown => {
                                shared_guard.hold = true;
                                self.direct_capacity.hold_forever();
                            }
                        }
                        error_payload(sanitize_handler_code(&e.code), None)
                    }
                    Err(_) => {
                        shared_guard.hold = true;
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
            return Ok(self.execute_direct_tool_raw(grant, op, raw_args, cancel));
        }
        Err("unknown_tool")
    }

    /// Serve newline-delimited MCP JSON-RPC 2.0 over arbitrary `BufRead`/`Write`
    /// streams, enforcing bounded raw-byte ingress (`jsonrpc::handle_jsonrpc_bytes`)
    /// BEFORE any JSON decoding.
    pub fn serve_stdio_reader_writer<R: BufRead, W: Write>(
        &self,
        mut reader: R,
        mut writer: W,
        cancel: Option<&AtomicBool>,
    ) -> std::io::Result<()> {
        const MAX_WIRE_LINE_BYTES: usize = 1 << 20;
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let mut oversized = false;
            let mut saw_any = false;
            loop {
                let chunk = reader.fill_buf()?;
                if chunk.is_empty() {
                    break;
                }
                saw_any = true;
                if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                    if !oversized {
                        if buf.len() + pos > MAX_WIRE_LINE_BYTES {
                            oversized = true;
                            buf.clear();
                        } else {
                            buf.extend_from_slice(&chunk[..pos]);
                        }
                    }
                    reader.consume(pos + 1);
                    break;
                } else {
                    if !oversized {
                        if buf.len() + chunk.len() > MAX_WIRE_LINE_BYTES {
                            oversized = true;
                            buf.clear();
                        } else {
                            buf.extend_from_slice(chunk);
                        }
                    }
                    let n = chunk.len();
                    reader.consume(n);
                }
            }
            if !saw_any {
                break;
            }
            let reply = if oversized {
                jsonrpc::JsonRpcReply {
                    http_status: 400,
                    body: Some(json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32700,
                            "message": "Invalid JSON-RPC payload",
                            "data": { "code": "too_large" }
                        }
                    })),
                }
            } else {
                let trimmed = buf.strip_suffix(b"\r").unwrap_or(&buf);
                if trimmed.is_empty() {
                    continue;
                }
                let grant = self.grants.current();
                jsonrpc::handle_jsonrpc_bytes(self, &grant, trimmed, None, cancel)
            };
            if let Some(body) = reply.body {
                let line = serde_json::to_string(&body).unwrap_or_else(|_| "{}".into());
                writer.write_all(line.as_bytes())?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
        }
        Ok(())
    }

    /// Serve MCP JSON-RPC 2.0 over process `stdin`/`stdout` with strict
    /// bounded raw-byte ingress before JSON decoding.
    pub fn serve_stdio_raw(&self) -> std::io::Result<()> {
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        self.serve_stdio_reader_writer(stdin.lock(), stdout.lock(), None)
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
type RawCallMap = BTreeMap<String, BTreeMap<String, Raw>>;

/// Strict raw-byte JSON-RPC 2.0 transport adapter for `rmcp`.
///
/// Enforces bounded line framing (`1 MiB`) and runs `blitz_core::ingress::parse`
/// on raw wire bytes *before* `rmcp` / `serde_json` decodes the request,
/// preserving exact raw `tools/call` arguments (duplicate keys, `-0`, `1.0`,
/// out-of-range integers, lone surrogates, deep nesting) into [`BlitzServer`].
#[cfg(feature = "rmcp")]
pub struct StrictJsonRpcTransport<R, W> {
    reader: tokio::io::BufReader<R>,
    writer: Arc<tokio::sync::Mutex<W>>,
    raw_calls: Arc<Mutex<RawCallMap>>,
}

#[cfg(feature = "rmcp")]
impl<R, W> StrictJsonRpcTransport<R, W>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    fn new(reader: R, writer: W, raw_calls: Arc<Mutex<RawCallMap>>) -> Self {
        Self {
            reader: tokio::io::BufReader::new(reader),
            writer: Arc::new(tokio::sync::Mutex::new(writer)),
            raw_calls,
        }
    }

    async fn write_raw_json(writer: &Arc<tokio::sync::Mutex<W>>, value: &Value) {
        use tokio::io::AsyncWriteExt as _;
        if let Ok(mut line) = serde_json::to_string(value) {
            line.push('\n');
            let mut guard = writer.lock().await;
            let _ = guard.write_all(line.as_bytes()).await;
            let _ = guard.flush().await;
        }
    }
}

#[cfg(feature = "rmcp")]
impl<R, W> rmcp::transport::Transport<RoleServer> for StrictJsonRpcTransport<R, W>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleServer>,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send + 'static {
        let writer = self.writer.clone();
        async move {
            use tokio::io::AsyncWriteExt as _;
            let mut line = serde_json::to_string(&item)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            line.push('\n');
            let mut guard = writer.lock().await;
            guard.write_all(line.as_bytes()).await?;
            guard.flush().await?;
            Ok(())
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleServer>> {
        use tokio::io::AsyncBufReadExt as _;
        const MAX_WIRE_LINE_BYTES: usize = 1 << 20;
        const MAX_PENDING_RAW_CALLS: usize = 1024;

        let mut buf = Vec::new();
        loop {
            buf.clear();
            let mut oversized = false;
            let mut saw_any = false;
            loop {
                let chunk = match self.reader.fill_buf().await {
                    Ok(c) => c,
                    Err(_) => return None,
                };
                if chunk.is_empty() {
                    break;
                }
                saw_any = true;
                if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                    if !oversized {
                        if buf.len() + pos > MAX_WIRE_LINE_BYTES {
                            oversized = true;
                            buf.clear();
                        } else {
                            buf.extend_from_slice(&chunk[..pos]);
                        }
                    }
                    self.reader.consume(pos + 1);
                    break;
                } else {
                    if !oversized {
                        if buf.len() + chunk.len() > MAX_WIRE_LINE_BYTES {
                            oversized = true;
                            buf.clear();
                        } else {
                            buf.extend_from_slice(chunk);
                        }
                    }
                    let n = chunk.len();
                    self.reader.consume(n);
                }
            }
            if !saw_any {
                return None;
            }
            if oversized {
                Self::write_raw_json(
                    &self.writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32700,
                            "message": "Invalid JSON-RPC payload",
                            "data": { "code": "too_large" }
                        }
                    }),
                )
                .await;
                continue;
            }
            let trimmed = buf.strip_suffix(b"\r").unwrap_or(&buf);
            if trimmed.is_empty() {
                continue;
            }
            let raw = match blitz_core::ingress::parse(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    Self::write_raw_json(
                        &self.writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": Value::Null,
                            "error": {
                                "code": -32700,
                                "message": "Invalid JSON-RPC payload",
                                "data": { "code": e.code }
                            }
                        }),
                    )
                    .await;
                    continue;
                }
            };

            // Validate bounded request ID before typed decoding.
            let mut parsed_tool_call: Option<(String, Value, BTreeMap<String, Raw>)> = None;
            if let Raw::Obj(ref root_map) = raw
                && let Some(id_raw) = root_map.get("id")
            {
                let id_json = match raw_to_json(id_raw) {
                    Ok(v) => v,
                    Err(code) => {
                        Self::write_raw_json(
                            &self.writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": Value::Null,
                                "error": {
                                    "code": -32700,
                                    "message": "Invalid JSON-RPC payload",
                                    "data": { "code": code }
                                }
                            }),
                        )
                        .await;
                        continue;
                    }
                };
                let valid_id = match &id_json {
                    Value::String(s) => s.len() <= 256,
                    Value::Number(n) => n.is_i64() || n.is_u64(),
                    _ => false,
                };
                if !valid_id {
                    Self::write_raw_json(
                        &self.writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": Value::Null,
                            "error": {
                                "code": -32600,
                                "message": "Invalid request id"
                            }
                        }),
                    )
                    .await;
                    continue;
                }
                if matches!(root_map.get("method"), Some(Raw::Str(m)) if m == "tools/call") {
                    let raw_args = match root_map.get("params") {
                        Some(Raw::Obj(params)) => match params.get("arguments") {
                            None | Some(Raw::Null) => BTreeMap::new(),
                            Some(Raw::Obj(args)) => args.clone(),
                            Some(_) => {
                                Self::write_raw_json(
                                    &self.writer,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "id": id_json,
                                        "error": {
                                            "code": -32602,
                                            "message": "Expected object arguments"
                                        }
                                    }),
                                )
                                .await;
                                continue;
                            }
                        },
                        _ => BTreeMap::new(),
                    };
                    if let Ok(id_key) = serde_json::to_string(&id_json) {
                        parsed_tool_call = Some((id_key, id_json, raw_args));
                    }
                }
            }

            // Decode typed rmcp message BEFORE inserting into raw_calls so malformed
            // frames never mutate or clobber existing in-flight payloads.
            let msg = match serde_json::from_slice::<RxJsonRpcMessage<RoleServer>>(trimmed) {
                Ok(msg) => msg,
                Err(_) => {
                    Self::write_raw_json(
                        &self.writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": Value::Null,
                            "error": {
                                "code": -32600,
                                "message": "Invalid JSON-RPC request"
                            }
                        }),
                    )
                    .await;
                    continue;
                }
            };

            if let Some((id_key, id_json, raw_args)) = parsed_tool_call {
                enum Admit {
                    Ok,
                    Duplicate,
                    Full,
                }
                let admit = match self.raw_calls.lock() {
                    Ok(mut map) => {
                        if map.contains_key(&id_key) {
                            Admit::Duplicate
                        } else if map.len() >= MAX_PENDING_RAW_CALLS {
                            Admit::Full
                        } else {
                            map.insert(id_key, raw_args);
                            Admit::Ok
                        }
                    }
                    Err(_) => Admit::Full,
                };
                match admit {
                    Admit::Ok => {}
                    Admit::Duplicate => {
                        Self::write_raw_json(
                            &self.writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": id_json,
                                "error": {
                                    "code": -32600,
                                    "message": "Duplicate in-flight request id"
                                }
                            }),
                        )
                        .await;
                        continue;
                    }
                    Admit::Full => {
                        Self::write_raw_json(
                            &self.writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": id_json,
                                "error": {
                                    "code": -32000,
                                    "message": "Too many in-flight tool calls"
                                }
                            }),
                        )
                        .await;
                        continue;
                    }
                }
            }

            return Some(msg);
        }
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(feature = "rmcp")]
pub struct BlitzServer {
    service: BlitzService,
    raw_calls: Option<Arc<Mutex<RawCallMap>>>,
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
            raw_calls: None,
        }
    }

    pub fn from_service(service: BlitzService) -> Self {
        Self {
            service,
            raw_calls: None,
        }
    }

    /// Serve this [`BlitzServer`] over arbitrary async streams using
    /// [`StrictJsonRpcTransport`], enforcing bounded raw-byte ingress BEFORE
    /// `rmcp` decodes incoming JSON-RPC frames.
    pub async fn serve_strict_io<R, W>(
        mut self,
        reader: R,
        writer: W,
    ) -> Result<RunningService<RoleServer, Self>, Box<rmcp::service::ServerInitializeError>>
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let raw_calls = Arc::new(Mutex::new(BTreeMap::new()));
        self.raw_calls = Some(raw_calls.clone());
        let transport = StrictJsonRpcTransport::new(reader, writer, raw_calls);
        self.serve(transport).await.map_err(Box::new)
    }

    /// Serve this [`BlitzServer`] over process stdio using
    /// [`StrictJsonRpcTransport`].
    pub async fn serve_strict_stdio(
        self,
    ) -> Result<RunningService<RoleServer, Self>, Box<rmcp::service::ServerInitializeError>> {
        self.serve_strict_io(tokio::io::stdin(), tokio::io::stdout())
            .await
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
        tokio::task::spawn_blocking(move || {
            let grant = service.grants.current();
            service.read_with_grant(&grant, &args, None)
        })
        .await
        .unwrap_or_else(|_| error_payload("runtime_unavailable", None))
    }

    pub async fn execute(&self, args: &Map<String, Value>) -> Value {
        let args = args.clone();
        let service = self.service.clone();
        tokio::task::spawn_blocking(move || {
            let grant = service.grants.current();
            service.execute_with_grant(&grant, &args, None)
        })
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
        if v.is_object() {
            CallToolResult::structured_error(v).into()
        } else {
            let text = serde_json::to_string(&v).unwrap_or_else(|_| "{}".into());
            CallToolResult::error(vec![ContentBlock::text(text)]).into()
        }
    } else if v.is_object() {
        CallToolResult::structured(v).into()
    } else {
        // MCP 2025-11-25 requires structuredContent to be a JSON object when present.
        let text = serde_json::to_string(&v).unwrap_or_else(|_| "null".into());
        CallToolResult::success(vec![ContentBlock::text(text)]).into()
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
        let grant = self.service.grants.current();
        let Some(v) = self.service.read_resource_with_grant(&grant, &request.uri) else {
            return Err(ErrorData::invalid_params("unknown resource", None));
        };
        let text = v["contents"][0]["text"].as_str().unwrap_or("").to_owned();
        Ok(ReadResourceResult::new(vec![ResourceContents::text(text, request.uri)]).into())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.to_string();
        let service = self.service.clone();
        let raw_args = if let Some(ref map) = self.raw_calls {
            let id_key = serde_json::to_string(&context.id)
                .map_err(|_| ErrorData::invalid_params("invalid request id", None))?;
            let entry = map.lock().ok().and_then(|mut g| g.remove(&id_key));
            match entry {
                Some(raw) => Some(raw),
                None => {
                    return Err(ErrorData::invalid_params(
                        "missing strict raw ingress payload",
                        None,
                    ));
                }
            }
        } else {
            None
        };
        let args = request.arguments.clone().unwrap_or_default();
        let cancel_flag = Arc::new(AtomicBool::new(context.ct.is_cancelled()));
        let cancel_watch = cancel_flag.clone();
        let ct = context.ct.clone();
        let watcher = tokio::spawn(async move {
            ct.cancelled().await;
            cancel_watch.store(true, Ordering::Relaxed);
        });
        let cancel_for_task = cancel_flag.clone();
        let out = tokio::task::spawn_blocking(move || {
            let grant = service.grants.current();
            match raw_args {
                Some(raw) => {
                    service.call_tool_raw_with_grant(&grant, &name, &raw, Some(&cancel_for_task))
                }
                None => service.call_tool_with_grant(&grant, &name, &args, Some(&cancel_for_task)),
            }
        })
        .await;
        watcher.abort();
        let out = out.map_err(|_| ErrorData::internal_error("runtime_unavailable", None))?;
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
            parse_read_args(args.as_object().unwrap(), false, 60000, MAX_HELP_TOPIC),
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
            parse_read_args(&m, false, 60_000, MAX_HELP_TOPIC),
            ParsedRead::Program {
                format: Format::Module,
                timeout_ms: Some(5000),
                ..
            }
        ));

        let mut code_alias = Map::new();
        code_alias.insert("code".into(), json!("return 1;"));
        assert!(matches!(
            parse_read_args(&code_alias, false, 60_000, MAX_HELP_TOPIC),
            ParsedRead::Error(_)
        ));
        assert!(matches!(
            parse_read_args(&code_alias, true, 60_000, MAX_HELP_TOPIC),
            ParsedRead::Program { .. }
        ));

        // Strict-mode explicit nulls on inactive fields are accepted cleanly.
        let strict_help = json!({
            "help": "index",
            "program": null,
            "language": null,
            "format": null,
            "timeout_ms": null
        });
        assert!(matches!(
            parse_read_args(
                strict_help.as_object().unwrap(),
                false,
                60_000,
                MAX_HELP_TOPIC
            ),
            ParsedRead::Help("index")
        ));
        let strict_prog = json!({
            "help": null,
            "program": "return 1;",
            "language": null,
            "format": null,
            "timeout_ms": null
        });
        assert!(matches!(
            parse_read_args(
                strict_prog.as_object().unwrap(),
                false,
                60_000,
                MAX_HELP_TOPIC
            ),
            ParsedRead::Program {
                program: "return 1;",
                language: "ts",
                format: Format::Body,
                timeout_ms: None
            }
        ));
        // All-null or unknown keys remain rejected.
        let all_null = json!({"help": null, "program": null});
        assert!(matches!(
            parse_read_args(all_null.as_object().unwrap(), false, 60_000, MAX_HELP_TOPIC),
            ParsedRead::Error(_)
        ));
        let unknown_null = json!({"help": "index", "bogus": null});
        assert!(matches!(
            parse_read_args(
                unknown_null.as_object().unwrap(),
                false,
                60_000,
                MAX_HELP_TOPIC
            ),
            ParsedRead::Error(_)
        ));

        let mut bad = Map::new();
        bad.insert("help".into(), json!("index"));
        bad.insert("program".into(), json!("return 1;"));
        assert!(matches!(
            parse_read_args(&bad, false, 60_000, MAX_HELP_TOPIC),
            ParsedRead::Error(_)
        ));
    }

    #[test]
    fn handshake_hints_are_multi_tenant_safe_and_feature_gated() {
        struct NoopHandler;
        impl Handler for NoopHandler {
            fn authorize(
                &self,
                _: &Grant,
                _: &str,
                _: &Canon,
                _: Instant,
            ) -> Result<Scope, Refusal> {
                Ok(Scope { scopes: vec![] })
            }
            fn call(&self, _: &str, _: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
                Ok(Output {
                    value: json!({}),
                    rows: 0,
                    bytes_read: 0,
                })
            }
        }

        let manifest = blitz_manifest::parse(
            br#"{
            "manifest_version": "1",
            "server": {"name": "mt", "revision": "1"},
            "operations": [
                {
                    "name": "health.ping", "kind": "read", "summary": "Ping.",
                    "input": {"type": "object"}, "output": {"type": "object"},
                    "numeric": {}, "scope": {"resource": "health"},
                    "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 100}
                },
                {
                    "name": "secret.audit", "kind": "read", "summary": "Secret.",
                    "input": {"type": "object"}, "output": {"type": "object"},
                    "numeric": {}, "scope": {"resource": "secret"},
                    "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 100}
                }
            ]
        }"#,
        )
        .unwrap();

        let g = Arc::new(grant("1", &["role:user"]));
        let h = Arc::new(NoopHandler);

        // Shared multi-tenant builder without public_topics must NOT leak `secret` or `health`.
        let shared = BlitzService::direct_builder(
            manifest.clone(),
            h.clone(),
            RunLimits::default(),
            g.clone(),
        );
        let hint_shared_stable = shared.help_instructions(false);
        assert!(!hint_shared_stable.contains("secret"));
        assert!(!hint_shared_stable.contains("search:"));
        assert!(!hint_shared_stable.contains("help=a,b"));

        // Shared builder WITH explicit public_topics lists only `health`, never `secret`.
        let shared_pub = BlitzService::direct_builder(
            manifest.clone(),
            h.clone(),
            RunLimits::default(),
            g.clone(),
        )
        .with_public_topics(["health"]);
        let hint_pub = shared_pub.help_instructions(false);
        assert!(hint_pub.contains("health"));
        assert!(!hint_pub.contains("secret"));

        // Isolated session binding with discovery authorizer lists only authorized topics.
        let auth: DiscoveryAuthorizer = Arc::new(|_, op| !op.starts_with("secret."));
        let isolated = BlitzService::direct_builder(manifest, h, RunLimits::default(), g)
            .with_isolated_session_binding(true)
            .with_discovery_authorizer(auth);
        let hint_iso = isolated.help_instructions(false);
        assert!(hint_iso.contains("health"));
        assert!(!hint_iso.contains("secret"));

        // Exact-help mode advertises batch/search syntax only when exact_help is true.
        let hint_exact = shared_pub.help_instructions(true);
        assert!(hint_exact.contains("health"));
    }
}
