use crate::{
    CodeActEngine, CodeActFailure, FailureFields, Language,
    engine::{fail, invalid_request},
};
use blitz_protocol::{
    Error, compact_json, now_ms,
    rmcp::model::{CacheScope, CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations},
};
use blitz_resources::{CacheHint, OverflowPolicy, OverflowStore};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// What happens to a result that is too long to return directly.
#[derive(Clone)]
pub enum CodeActOverflow {
    /// Store it privately and return a `resource_link`.
    ResourceLink {
        /// Must also serve the resources of the MCP server.
        store: Arc<dyn OverflowStore>,
        /// Largest result that is returned directly.
        inline_bytes: usize,
        /// Lifetime of a stored result.
        ttl_ms: u64,
    },
    /// Return the complete JSON up to the hard limit, for a broker that stores
    /// large results itself.
    InlineBounded,
}

/// Arguments of the tool.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct CodeActRequest {
    /// `index`, or comma-separated namespaces and functions.
    pub help: Option<String>,
    /// Async function body that returns JSON data.
    pub code: Option<String>,
    /// TypeScript by default.
    pub language: Option<Language>,
    /// Milliseconds; must be an integer.
    pub timeout_ms: Option<f64>,
}

/// The complete MCP tool: help, programs and large results.
pub struct CodeAct<C> {
    engine: CodeActEngine<C>,
    overflow: CodeActOverflow,
    text_content: bool,
}

impl<C: Clone + Send + Sync + 'static> CodeAct<C> {
    /// Add result handling to an engine.
    ///
    /// # Errors
    /// Fails if stored results would have no lifetime.
    pub fn new(engine: CodeActEngine<C>, overflow: CodeActOverflow) -> Result<Self, Error> {
        if matches!(overflow, CodeActOverflow::ResourceLink { ttl_ms: 0, .. }) {
            return Err(Error::new("invalid_ttl"));
        }
        Ok(Self {
            engine,
            overflow,
            text_content: true,
        })
    }

    /// Whether to repeat a successful structured result as JSON text, as MCP
    /// recommends, for clients that read only `content`. Disable it only when
    /// every client reads `structuredContent`, to avoid sending the data twice.
    #[must_use]
    pub const fn text_content(mut self, enabled: bool) -> Self {
        self.text_content = enabled;
        self
    }

    /// The engine behind the tool.
    #[must_use]
    pub const fn engine(&self) -> &CodeActEngine<C> {
        &self.engine
    }

    /// The listing of the tool. It stays small, however large the SDK is.
    #[must_use]
    pub fn tool(name: &str, description: &str) -> Tool {
        let mut schema = JsonObject::new();
        schema.insert("type".into(), json!("object"));
        schema.insert(
            "properties".into(),
            json!({
                "help": {
                    "type": "string",
                    "description": "index, or comma-separated namespaces/functions",
                },
                "code": {
                    "type": "string",
                    "description": "Async function body; return JSON data",
                },
                "language": {"type": "string", "enum": ["ts", "js"]},
                "timeout_ms": {"type": "number"},
            }),
        );
        Tool::new(name.to_owned(), description.to_owned(), schema)
            .with_annotations(ToolAnnotations::new().read_only(true))
    }

    /// Handle one call with exactly one of `help` or `code`.
    ///
    /// `principal` is the verified authorization context that owns a stored
    /// result. Cancel `cancelled`, or drop the future, to stop the program.
    pub async fn call(
        &self,
        arguments: Option<JsonObject>,
        context: C,
        principal: &str,
        cancelled: &CancellationToken,
    ) -> CallToolResult {
        let result = tokio::select! {
            biased;
            () = cancelled.cancelled() => Err(fail("aborted", "The request was cancelled", None)),
            result = self.respond(arguments, context, principal) => result,
        };
        result.unwrap_or_else(|failure| failure_result(&failure))
    }

    async fn respond(
        &self,
        arguments: Option<JsonObject>,
        context: C,
        principal: &str,
    ) -> Result<CallToolResult, Box<CodeActFailure>> {
        let arguments = Value::Object(arguments.unwrap_or_default());
        let request: CodeActRequest = serde_json::from_value(arguments)
            .map_err(|_| fail("invalid_request", "An argument has the wrong type", None))?;
        let code = match (request.help, request.code) {
            (Some(topic), None) => {
                let document = self.engine.registry().help(Some(&topic))?;
                return self.project(json!(document));
            }
            (None, Some(code)) => code,
            _ => {
                return Err(Box::new(CodeActFailure::new(
                    "invalid_request",
                    "Provide exactly one of help or code",
                    FailureFields {
                        valid_options: Some(vec!["help".into(), "code".into()]),
                        hint: Some(r#"Start with {"help":"index"}."#.into()),
                        ..Default::default()
                    },
                )));
            }
        };
        // The engine refuses zero with the accepted range.
        let timeout = request.timeout_ms.map(|limit| {
            Duration::try_from_secs_f64(limit / 1000.0)
                .ok()
                .filter(|_| limit.fract() == 0.0)
                .unwrap_or_default()
        });
        let language = request.language.unwrap_or_default();
        let value = self.engine.run(&code, language, timeout, context).await?;
        let structured = json!({"result": value});
        match &self.overflow {
            CodeActOverflow::InlineBounded => self.project(structured),
            CodeActOverflow::ResourceLink {
                store,
                inline_bytes,
                ttl_ms,
            } => {
                let policy = OverflowPolicy::new(
                    *inline_bytes,
                    CacheHint::new(*ttl_ms, CacheScope::Private),
                );
                // The threshold covers the data once, without the text copy.
                let mut result = CallToolResult::default();
                result.structured_content = Some(structured.clone());
                let stored = if principal.is_empty() {
                    policy.plan(&result).and_then(|payload| match payload {
                        None => Ok(result),
                        Some(_) => Err(Error::new("invalid_principal")),
                    })
                } else {
                    now_ms().and_then(|now| policy.apply(result, store.as_ref(), principal, now))
                };
                match stored {
                    Ok(result) if result.content.is_empty() => self.project(structured),
                    Ok(link) => Ok(link),
                    Err(_) => Err(fail(
                        "overflow_unavailable",
                        "The large result could not be stored",
                        Some(&format!("Return at most {inline_bytes} bytes.")),
                    )),
                }
            }
        }
    }

    fn project(&self, structured: Value) -> Result<CallToolResult, Box<CodeActFailure>> {
        let mut result = CallToolResult::default();
        if self.text_content {
            let text = compact_json(&structured)
                .map_err(|_| invalid_request("The result is not JSON data", "code"))?;
            result.content = vec![ContentBlock::text(String::from_utf8_lossy(&text))];
        }
        result.structured_content = Some(structured);
        Ok(result)
    }
}

/// The tool result for a failure, for tools that share the error format.
#[must_use]
pub fn failure_result(failure: &CodeActFailure) -> CallToolResult {
    let mut result = CallToolResult::default();
    result.content = vec![ContentBlock::text(json!(failure).to_string())];
    result.structured_content = Some(json!({"error": failure}));
    result.is_error = Some(true);
    result
}
