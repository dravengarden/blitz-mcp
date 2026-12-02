#![forbid(unsafe_code)]

use std::collections::BTreeMap;
mod browser;
mod github;
mod upstream;

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blitz_core::ingress::{Canon, to_json};
use blitz_sandbox::broker::{
    CallContext, Grant, Handler, HandlerError, Output, Refusal, Scope, Settlement,
};
use blitz_sandbox::runtime::{Mode, RunLimits, Runtime, Tools};
use blitz_server::{BlitzService, MemoryReceiptStore, RuntimeBackend, SurfaceConfig};
use serde_json::json;

const SCOPE: &str = "benchmark:fixture";
const PREFIX: &str = "/fixture/";

struct Fixture {
    files: BTreeMap<String, String>,
}

fn failure(code: &str) -> HandlerError {
    HandlerError {
        code: code.into(),
        settlement: Settlement::Done { rows: 0, bytes: 0 },
    }
}

impl Handler for Fixture {
    fn authorize(
        &self,
        grant: &Grant,
        operation: &str,
        _: &Canon,
        _: Instant,
    ) -> Result<Scope, Refusal> {
        if !matches!(operation, "fixture.list" | "fixture.read")
            || !grant.scopes.iter().any(|scope| scope == SCOPE)
        {
            return Err(Refusal::PermissionDenied);
        }
        Ok(Scope {
            scopes: vec![SCOPE.into()],
        })
    }

    fn call(
        &self,
        operation: &str,
        arguments: &Canon,
        ctx: &CallContext,
    ) -> Result<Output, HandlerError> {
        if !ctx.scope.scopes.iter().any(|scope| scope == SCOPE) {
            return Err(failure("permission_denied"));
        }
        let arguments = to_json(arguments);
        let value = match operation {
            "fixture.list" => json!(self.files.keys().collect::<Vec<_>>()),
            "fixture.read" => {
                let paths = arguments["paths"]
                    .as_array()
                    .ok_or_else(|| failure("invalid_argument"))?;
                let entries = paths
                    .iter()
                    .map(|path| {
                        let path = path.as_str().ok_or_else(|| failure("invalid_argument"))?;
                        let content = self.files.get(path).ok_or_else(|| failure("not_found"))?;
                        Ok(json!({"path": path, "content": content}))
                    })
                    .collect::<Result<Vec<_>, HandlerError>>()?;
                json!(entries)
            }
            _ => return Err(failure("permission_denied")),
        };
        let bytes = serde_json::to_vec(&value)
            .map_err(|_| failure("internal_error"))?
            .len() as u64;
        let rows = value.as_array().map_or(0, |items| items.len() as u64);
        if rows > ctx.max_rows || bytes > ctx.max_bytes {
            return Err(failure("result_too_large"));
        }
        Ok(Output {
            value,
            rows,
            bytes_read: bytes,
        })
    }
}

struct Dispatch(Arc<dyn Handler>);

impl Handler for Dispatch {
    fn authorize(
        &self,
        grant: &Grant,
        op: &str,
        args: &Canon,
        now: Instant,
    ) -> Result<Scope, Refusal> {
        self.0.authorize(grant, op, args, now)
    }

    fn call(&self, op: &str, args: &Canon, ctx: &CallContext) -> Result<Output, HandlerError> {
        self.0.call(op, args, ctx)
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next().ok_or("fixture snapshot is required")?;
    let mut action = None;
    let mut direct_only = false;
    #[cfg(feature = "preview")]
    let mut structured_page = false;
    #[cfg(feature = "preview")]
    let mut exact_help = false;
    let mut browser_surface = SurfaceConfig {
        max_timeout_ms: 10_000,
        expose_direct_tools: false,
        ..SurfaceConfig::default()
    };
    let (root, manifest, handler): (Option<PathBuf>, &[u8], Arc<dyn Handler>) =
        if first == "--github" {
            let variant = args.next().ok_or("GitHub variant is required")?;
            let (root, manifest) = match variant.to_str() {
                Some("direct-only") => {
                    direct_only = true;
                    (None, include_bytes!("../github-direct.json").as_slice())
                }
                Some("blitz") => (
                    Some(PathBuf::from(
                        args.next().ok_or("runtime root is required")?,
                    )),
                    include_bytes!("../github.json").as_slice(),
                ),
                Some("compact") => (
                    Some(PathBuf::from(
                        args.next().ok_or("runtime root is required")?,
                    )),
                    include_bytes!("../github-compact.json").as_slice(),
                ),
                _ => return Err("invalid GitHub variant".into()),
            };
            let mut upstream = Command::new(args.next().ok_or("GitHub server is required")?);
            upstream.args(args);
            (root, manifest, Arc::new(github::GitHub::connect(upstream)?))
        } else if first == "--browser" {
            let variant = args.next().ok_or("browser variant is required")?;
            let manifest = match variant.to_str() {
                Some("direct-only") => {
                    direct_only = true;
                    browser_surface.expose_direct_tools = true;
                    browser_surface.expose_status = false;
                    include_bytes!("../browser-direct-only.json").as_slice()
                }
                Some("direct" | "direct-hint") => {
                    if variant == "direct-hint" {
                        browser_surface.instructions = Some(
                            include_str!("../../../eval/native/cases/web01/write-hint.txt")
                                .trim()
                                .into(),
                        );
                    }
                    browser_surface.expose_direct_tools = true;
                    include_bytes!("../browser-direct.json").as_slice()
                }
                Some("hint") => {
                    browser_surface.instructions = Some(
                        include_str!("../../../eval/native/cases/web01/help-hint.txt")
                            .trim()
                            .into(),
                    );
                    include_bytes!("../browser.json").as_slice()
                }
                #[cfg(feature = "preview")]
                Some("exact-help" | "batch-guided" | "structured-guided") => {
                    exact_help = true;
                    structured_page = variant == "structured-guided";
                    include_bytes!("../browser.json").as_slice()
                }
                Some("blitz" | "batch") => include_bytes!("../browser.json").as_slice(),
                _ => return Err("invalid browser variant".into()),
            };
            let root = if direct_only {
                None
            } else {
                Some(PathBuf::from(
                    args.next().ok_or("runtime root is required")?,
                ))
            };
            let mut server = Command::new(args.next().ok_or("Playwright server is required")?);
            server.args(args);
            let browser = Arc::new(browser::Browser(Mutex::new(upstream::Client::connect(
                server,
            )?)));
            action = Some(browser.clone());
            (root, manifest, browser)
        } else {
            let (snapshot, root, manifest) = if first == "--direct-only" {
                direct_only = true;
                let snapshot = PathBuf::from(args.next().ok_or("fixture snapshot is required")?);
                if args.next().is_some() {
                    return Err("unexpected argument".into());
                }
                (
                    snapshot,
                    None,
                    include_bytes!("../manifest-direct.json").as_slice(),
                )
            } else {
                let snapshot = PathBuf::from(first);
                let root = PathBuf::from(args.next().ok_or("runtime root is required")?);
                if args.next().is_some() {
                    return Err("unexpected argument".into());
                }
                (
                    snapshot,
                    Some(root),
                    include_bytes!("../manifest.json").as_slice(),
                )
            };
            let raw = std::fs::read(snapshot)?;
            if raw.len() > 16_384 {
                return Err("fixture snapshot exceeds 16 KiB".into());
            }
            let files: BTreeMap<String, String> = serde_json::from_slice(&raw)?;
            if files.len() > 32
                || files.keys().any(|path| {
                    path.strip_prefix(PREFIX).is_none_or(|relative| {
                        relative
                            .split('/')
                            .any(|part| matches!(part, "" | "." | ".."))
                    })
                })
            {
                return Err("invalid fixture snapshot paths".into());
            }
            (root, manifest, Arc::new(Fixture { files }))
        };
    #[cfg(feature = "preview")]
    let structured_manifest;
    #[cfg(feature = "preview")]
    let manifest = if structured_page {
        let mut document: serde_json::Value = serde_json::from_slice(manifest)?;
        let operations = document["operations"]
            .as_array_mut()
            .ok_or("missing operations")?;
        operations.push(serde_json::from_slice(include_bytes!(
            "../browser-page.json"
        ))?);
        structured_manifest = serde_json::to_vec(&document)?;
        structured_manifest.as_slice()
    } else {
        manifest
    };
    let manifest =
        blitz_manifest::parse(manifest).map_err(|error| format!("invalid manifest: {error:?}"))?;
    let limits = if action.is_some() {
        RunLimits {
            timeout: Duration::from_secs(10),
            max_output: 32 << 10,
            ..RunLimits::default()
        }
    } else {
        RunLimits::default()
    };
    let grant = Arc::new(Grant {
        session: "benchmark-stdio".into(),
        revision: "1".into(),
        scopes: vec![SCOPE.into()],
    });
    let mut builder = if direct_only {
        BlitzService::direct_builder(manifest, Arc::new(Dispatch(handler)), limits, grant)
    } else {
        let root = root.ok_or("runtime root is required")?;
        let mut tools = Tools::from_env().ok_or("Blitz runtime tools are required")?;
        let supervisor = std::env::current_exe()?.with_file_name("blitz-supervisor");
        if supervisor.is_file() {
            tools.supervisor = supervisor;
        }
        let runtime =
            tokio::task::spawn_blocking(move || Runtime::start(tools, &root, Mode::Dev)).await??;
        BlitzService::builder(
            manifest,
            RuntimeBackend::single(runtime),
            Arc::new(Dispatch(handler)),
            limits,
            grant,
        )
    }
    .with_isolated_session_binding(true);
    if let Some(executor) = action {
        builder = builder
            .with_action_executor(executor)
            .with_receipt_store(Arc::new(MemoryReceiptStore::new()))
            .with_allow_ephemeral_receipts(true)
            .with_surface(browser_surface);
    }
    #[cfg(feature = "preview")]
    let builder = if direct_only {
        builder
    } else {
        builder
            .with_exact_help(exact_help)
            .with_help_hints(exact_help)
    };
    let service = builder.build();
    tokio::task::spawn_blocking(move || service.serve_stdio_raw()).await??;
    Ok(())
}
