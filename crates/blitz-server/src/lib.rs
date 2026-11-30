//! Blitz MCP server: the lean read profile on the official Rust SDK (rmcp).
//!
//! Exposes exactly the profile's resident tools, `status` and `read`, with
//! definitions taken verbatim from `spec/tools/`. `read` either returns
//! revisioned help generated from the manifest or runs one program in the
//! sandbox runtime against the integrator's read [`Handler`]. Both MCP
//! protocol eras supported by rmcp (`2025-11-25` with `initialize`,
//! `2026-07-28` stateless) are served by the same handler.
//!
//! `execute` is not exposed by this server: v1 actions need gated action
//! adapters, which are not implemented yet.

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

use blitz_manifest::Manifest;
/// The authenticated session grant: resolved from the server's
/// [`GrantProvider`] for every `status` and at the start of every run, and
/// bound into that run, so the integrator's grant decisions are made for
/// (and intersected with) exactly that snapshot of the session's grant.
pub use blitz_sandbox::broker::Grant;
use blitz_sandbox::broker::Handler;
use blitz_sandbox::runtime::{Outcome, RunLimits, Runtime};
use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ErrorData, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use serde_json::{Value, json};

const STATUS_TOOL: &str = include_str!("../../../spec/tools/status.json");
const READ_TOOL: &str = include_str!("../../../spec/tools/read.json");
const ERRORS: &str = include_str!("../../../spec/errors.json");
const MAX_PROGRAM: usize = 32 * 1024;
const MAX_HELP_TOPIC: usize = 128;

/// The profile's resident tool definitions, in a fixed order (prompt-cache
/// stability).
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

pub struct BlitzServer {
    manifest: Manifest,
    help: Value,
    runtime: Arc<Mutex<Runtime>>,
    handler: Arc<dyn Handler>,
    limits: RunLimits,
    grants: Arc<dyn GrantProvider>,
}

impl BlitzServer {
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

    fn status(&self) -> Value {
        status_payload(&self.manifest, &self.grants.current())
    }

    /// `help` topics: "index", or one topic name from the index.
    fn help(&self, topic: &str) -> Value {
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

    async fn read(&self, args: &serde_json::Map<String, Value>) -> Value {
        let program = args.get("program").and_then(Value::as_str);
        let help = args.get("help").and_then(Value::as_str);
        let known = args
            .keys()
            .all(|k| matches!(k.as_str(), "program" | "language" | "format" | "help"));
        match (program, help) {
            (Some(_), Some(_)) | (None, None) => error_payload("invalid_argument", None),
            _ if !known => error_payload("invalid_argument", None),
            (None, Some(topic)) if topic.len() <= MAX_HELP_TOPIC => self.help(topic),
            (None, Some(_)) => error_payload("invalid_help", None),
            (Some(p), None) => {
                let language = args.get("language").and_then(Value::as_str).unwrap_or("ts");
                if p.len() > MAX_PROGRAM
                    || !matches!(language, "ts" | "js")
                    || args.get("format").is_some_and(|f| f != "body")
                {
                    return error_payload("invalid_argument", None);
                }
                let (program, language) = (p.to_owned(), language.to_owned());
                let (runtime, handler, limits, manifest, grants) = (
                    self.runtime.clone(),
                    self.handler.clone(),
                    self.limits.clone(),
                    self.manifest.clone(),
                    self.grants.clone(),
                );
                let outcome = tokio::task::spawn_blocking(move || {
                    let mut rt = runtime.lock().map_err(|_| ())?;
                    // Resolved once the run holds the runtime, so a run
                    // queued behind another sees the latest revision; the
                    // snapshot then stays fixed for the whole run.
                    let grant = grants.current();
                    Ok::<_, ()>(rt.run(&program, &language, &manifest, handler, &grant, &limits))
                })
                .await;
                match outcome {
                    Ok(Ok(Outcome::Value {
                        value,
                        calls,
                        bytes,
                        elapsed,
                    })) => {
                        json!({"value": value, "usage": {"calls": calls, "bytes": bytes, "elapsed_ms": elapsed.as_millis() as u64}})
                    }
                    Ok(Ok(Outcome::Error { code, path })) => error_payload(&code, path.as_deref()),
                    _ => error_payload("runtime_unavailable", None),
                }
            }
        }
    }
}

/// `status` payload for one resolved grant.
fn status_payload(manifest: &Manifest, grant: &Grant) -> Value {
    json!({
        "server_revision": manifest.server_revision,
        "help_revision": manifest.revision,
        "features": {"read": true, "execute": false},
        "grant": {"mode": "read", "revision": grant.revision, "scopes": grant.scopes},
    })
}

fn result(v: Value) -> CallToolResponse {
    if v.get("error").is_some() {
        CallToolResult::structured_error(v).into()
    } else {
        CallToolResult::structured(v).into()
    }
}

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
        let manifest =
            blitz_manifest::parse(include_bytes!("../../../examples/commerce/manifest.json"))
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
}
