//! Blitz MCP server: the lean read profile on the official Rust SDK (`rmcp`)
//! or embedded inside a host's own MCP transport via [`ReadService`].
//!
//! Exposes exactly the profile's resident tools, `status` and `read`, with
//! definitions taken verbatim from `spec/tools/`. `read` either returns
//! revisioned help generated from the manifest or runs one program in the
//! sandbox runtime against the integrator's read [`Handler`]. Both MCP
//! protocol eras (`2025-11-25` with `initialize`, `2026-07-28` stateless) are
//! served by the same surface.
//!
//! `execute` is not exposed by this server: v1 actions need gated action
//! adapters, which are not implemented yet.

#![forbid(unsafe_code)]

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use blitz_manifest::Manifest;
/// The authenticated session grant: resolved from the server's
/// [`GrantProvider`] for every `status` and at the start of every run (or
/// supplied per request via [`ReadService::read_sync_with_grant`]), and bound
/// into that run, so the integrator's grant decisions are made for (and
/// intersected with) exactly that snapshot of the session's grant.
pub use blitz_sandbox::broker::Grant;
use blitz_sandbox::broker::Handler;
use blitz_sandbox::runtime::{Format, Outcome, RunLimits, Runtime};
use serde_json::{Value, json};

#[cfg(feature = "rmcp")]
use rmcp::ServerHandler;
#[cfg(feature = "rmcp")]
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ErrorData, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig, Tool,
};
#[cfg(feature = "rmcp")]
use rmcp::service::{RequestContext, RoleServer};

const STATUS_TOOL: &str = include_str!("../spec/status.json");
const READ_TOOL: &str = include_str!("../spec/read.json");
const ERRORS: &str = include_str!("../spec/errors.json");
const MAX_PROGRAM: usize = 32 * 1024;
const MAX_HELP_TOPIC: usize = 128;

/// The profile's resident tool definitions as raw JSON values, in a fixed
/// order (prompt-cache stability). Suitable for hosts with custom transports.
pub fn resident_tools_json() -> Vec<Value> {
    [STATUS_TOOL, READ_TOOL]
        .iter()
        .map(|t| serde_json::from_str(t).expect("spec tool definitions parse"))
        .collect()
}

/// The profile's resident tool definitions as `rmcp` tools, in a fixed order.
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

/// Source of the session's current authenticated grant. Consulted for every
/// `status` and once at the start of every run (after the run is admitted to
/// the runtime), so a grant revision change (narrowing, revocation) applies
/// to the next run; a run keeps the snapshot it started with. Must be cheap
/// and must not block for long: it runs on the request path.
pub trait GrantProvider: Send + Sync {
    fn current(&self) -> Grant;
}

/// A fixed grant (for example a demo or a single-session stdio process).
impl GrantProvider for Grant {
    fn current(&self) -> Grant {
        self.clone()
    }
}

/// Transport-neutral synchronous core of the Blitz lean read profile.
///
/// Hosts that own their own MCP transport (such as synchronous HTTP/stdio
/// routers) can embed [`ReadService`] directly without pulling in `rmcp` or
/// `tokio`, while [`BlitzServer`] wraps it for `rmcp`.
#[derive(Clone)]
pub struct ReadService {
    manifest: Manifest,
    help: Value,
    runtime: Arc<Mutex<Runtime>>,
    handler: Arc<dyn Handler>,
    limits: RunLimits,
    grants: Arc<dyn GrantProvider>,
}

enum ParsedRead<'a> {
    Help(&'a str),
    Program {
        program: &'a str,
        language: &'a str,
        format: Format,
    },
    Error(Value),
}

fn parse_read_args(args: &serde_json::Map<String, Value>) -> ParsedRead<'_> {
    let known = args
        .keys()
        .all(|k| matches!(k.as_str(), "program" | "language" | "format" | "help"));
    if !known {
        return ParsedRead::Error(error_payload("invalid_argument", None));
    }
    match (args.get("program"), args.get("help")) {
        (None, Some(Value::String(topic))) => {
            if args.contains_key("language") || args.contains_key("format") {
                return ParsedRead::Error(error_payload("invalid_argument", None));
            }
            if topic.len() <= MAX_HELP_TOPIC {
                ParsedRead::Help(topic)
            } else {
                ParsedRead::Error(error_payload("invalid_help", None))
            }
        }
        (Some(Value::String(p)), None) => {
            let language = match args.get("language") {
                None => "ts",
                Some(Value::String(s)) if matches!(s.as_str(), "ts" | "js") => s.as_str(),
                Some(_) => return ParsedRead::Error(error_payload("invalid_argument", None)),
            };
            let format = match args.get("format") {
                None => Format::Body,
                Some(Value::String(s)) => match Format::parse(s) {
                    Some(f) => f,
                    None => return ParsedRead::Error(error_payload("invalid_argument", None)),
                },
                Some(_) => return ParsedRead::Error(error_payload("invalid_argument", None)),
            };
            if p.len() > MAX_PROGRAM {
                return ParsedRead::Error(error_payload("invalid_argument", None));
            }
            ParsedRead::Program {
                program: p,
                language,
                format,
            }
        }
        _ => ParsedRead::Error(error_payload("invalid_argument", None)),
    }
}

fn outcome_payload(outcome: Result<Outcome, ()>) -> Value {
    match outcome {
        Ok(Outcome::Value {
            value,
            logs,
            calls,
            bytes,
            elapsed,
        }) => {
            let mut out = json!({
                "value": value,
                "usage": {"calls": calls, "bytes": bytes, "elapsed_ms": elapsed.as_millis() as u64},
            });
            if let Some(logs) = logs {
                out["logs"] = json!(logs);
            }
            out
        }
        Ok(Outcome::Error { code, path }) => error_payload(&code, path.as_deref()),
        Err(()) => error_payload("runtime_unavailable", None),
    }
}

impl ReadService {
    pub fn new(
        manifest: Manifest,
        runtime: Runtime,
        handler: Arc<dyn Handler>,
        limits: RunLimits,
        grants: Arc<dyn GrantProvider>,
    ) -> Self {
        let help = blitz_manifest::help(&manifest);
        Self {
            manifest,
            help,
            runtime: Arc::new(Mutex::new(runtime)),
            handler,
            limits,
            grants,
        }
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// `status` payload using the configured [`GrantProvider`].
    pub fn status(&self) -> Value {
        status_payload(&self.manifest, &self.grants.current())
    }

    /// `status` payload for an explicit per-request authenticated [`Grant`].
    pub fn status_for(&self, grant: &Grant) -> Value {
        status_payload(&self.manifest, grant)
    }

    /// `help` topics: `"index"`, or one topic name from the index.
    pub fn help(&self, topic: &str) -> Value {
        if topic == "index" {
            return json!({"revision": self.help["revision"], "index": self.help["index"]});
        }
        match self.help["topics"].get(topic) {
            Some(t) => {
                // Describe-only action entries are omitted while the grant
                // is read-only.
                json!({"revision": self.help["revision"], "topic": topic, "declarations": t["declarations"]})
            }
            None => error_payload("invalid_help", None),
        }
    }

    /// Synchronously handle one `read` tool call using the configured
    /// [`GrantProvider`].
    pub fn read_sync(&self, args: &serde_json::Map<String, Value>) -> Value {
        self.read_sync_with(args, || self.grants.current(), None)
    }

    /// Synchronously handle one `read` tool call bound to an explicit
    /// per-request authenticated [`Grant`].
    pub fn read_sync_with_grant(
        &self,
        args: &serde_json::Map<String, Value>,
        grant: &Grant,
    ) -> Value {
        self.read_sync_with(args, || grant.clone(), None)
    }

    /// Synchronously handle one `read` tool call bound to an explicit
    /// per-request authenticated [`Grant`] and cooperative cancellation flag.
    pub fn read_sync_with_grant_and_cancel(
        &self,
        args: &serde_json::Map<String, Value>,
        grant: &Grant,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        self.read_sync_with(args, || grant.clone(), cancel)
    }

    fn read_sync_with(
        &self,
        args: &serde_json::Map<String, Value>,
        resolve_grant: impl FnOnce() -> Grant,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        match parse_read_args(args) {
            ParsedRead::Error(err) => err,
            ParsedRead::Help(topic) => self.help(topic),
            ParsedRead::Program {
                program,
                language,
                format,
            } => {
                let outcome = self.runtime.lock().map_err(|_| ()).map(|mut rt| {
                    // Resolved once the run holds the runtime, so a run
                    // queued behind another sees the latest revision; the
                    // snapshot then stays fixed for the whole run.
                    let grant = resolve_grant();
                    rt.run_with_format_and_cancel(
                        program,
                        language,
                        format,
                        &self.manifest,
                        self.handler.clone(),
                        &grant,
                        &self.limits,
                        cancel,
                    )
                });
                outcome_payload(outcome)
            }
        }
    }
}

/// `status` payload for one resolved grant.
pub fn status_payload(manifest: &Manifest, grant: &Grant) -> Value {
    json!({
        "server_revision": manifest.server_revision,
        "help_revision": manifest.revision,
        "features": {"read": true, "execute": false},
        "grant": {"mode": "read", "revision": grant.revision, "scopes": grant.scopes},
    })
}

#[cfg(feature = "rmcp")]
pub struct BlitzServer {
    service: ReadService,
}

#[cfg(feature = "rmcp")]
impl BlitzServer {
    pub fn new(
        manifest: Manifest,
        runtime: Runtime,
        handler: Arc<dyn Handler>,
        limits: RunLimits,
        grants: Arc<dyn GrantProvider>,
    ) -> Self {
        Self {
            service: ReadService::new(manifest, runtime, handler, limits, grants),
        }
    }

    pub fn service(&self) -> &ReadService {
        &self.service
    }

    pub fn status(&self) -> Value {
        self.service.status()
    }

    pub async fn read(&self, args: &serde_json::Map<String, Value>) -> Value {
        match parse_read_args(args) {
            ParsedRead::Error(err) => err,
            ParsedRead::Help(topic) => self.service.help(topic),
            ParsedRead::Program {
                program,
                language,
                format,
            } => {
                let (program, language) = (program.to_owned(), language.to_owned());
                let service = self.service.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    let mut rt = service.runtime.lock().map_err(|_| ())?;
                    let grant = service.grants.current();
                    Ok::<_, ()>(rt.run_with_format(
                        &program,
                        &language,
                        format,
                        &service.manifest,
                        service.handler.clone(),
                        &grant,
                        &service.limits,
                    ))
                })
                .await;
                match outcome {
                    Ok(res) => outcome_payload(res),
                    Err(_) => error_payload("runtime_unavailable", None),
                }
            }
        }
    }
}

#[cfg(feature = "rmcp")]
fn result(v: Value) -> CallToolResponse {
    if v.get("error").is_some() {
        CallToolResult::structured_error(v).into()
    } else {
        CallToolResult::structured(v).into()
    }
}

#[cfg(feature = "rmcp")]
impl ServerHandler for BlitzServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        info.protocol_version = ProtocolVersion::LATEST;
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: resident_tools(),
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.clone().unwrap_or_default();
        match request.name.as_ref() {
            "status" if args.is_empty() => Ok(result(self.status())),
            "status" => Ok(result(error_payload("invalid_argument", None))),
            "read" => Ok(result(self.read(&args).await)),
            _ => Err(ErrorData::invalid_params("unknown tool", None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::RwLock;

    /// A provider whose grant the test changes between requests.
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
        // A revocation is visible at the next resolution.
        *live.0.write().unwrap() = grant("2", &[]);
        let s = status_payload(&manifest, &live.current());
        assert_eq!(s["grant"]["revision"], "2");
        assert_eq!(s["grant"]["scopes"], json!([]));
        // A fixed grant is its own provider.
        let fixed: Arc<dyn GrantProvider> = Arc::new(grant("3", &["x"]));
        assert_eq!(fixed.current().revision, "3");
    }

    #[test]
    fn read_args_accept_module_and_reject_invalid_combinations() {
        let ok_mod: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "program": "export default async () => 1;",
            "format": "module",
            "language": "ts"
        }))
        .unwrap();
        assert!(matches!(
            parse_read_args(&ok_mod),
            ParsedRead::Program {
                format: Format::Module,
                language: "ts",
                ..
            }
        ));

        let bad_help: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "help": "index",
            "format": "module"
        }))
        .unwrap();
        assert!(matches!(parse_read_args(&bad_help), ParsedRead::Error(_)));

        let bad_fmt: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "program": "return 1;",
            "format": "script"
        }))
        .unwrap();
        assert!(matches!(parse_read_args(&bad_fmt), ParsedRead::Error(_)));

        let non_str_help: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "program": "return 1;",
            "help": 123
        }))
        .unwrap();
        assert!(matches!(
            parse_read_args(&non_str_help),
            ParsedRead::Error(_)
        ));
    }
}
