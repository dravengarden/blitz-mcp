//! Stable MCP Apps: separate sandboxed HTML resources from model summaries.

use blitz_protocol::{Error, ResourceUri, Result, compact_json, from_json, profile, to_json};
use rmcp::model::{
    CacheScope, CallToolResult, ContentBlock, MetaObject, ReadResourceResult, Resource,
    ResourceContents, Tool,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Stable MCP Apps extension identifier.
pub const UI_EXTENSION_ID: &str = "io.modelcontextprotocol/ui";
/// HTML media type of an MCP App.
pub const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";

/// Explicit resource-level CSP origins. Empty lists are restrictive defaults;
/// wildcard origins, paths, alternate schemes and arbitrary CSP expressions
/// are not permitted by the Blitz profile.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Csp {
    /// HTTPS origins the app may connect to.
    #[serde(default)]
    pub connect_domains: Vec<String>,
    /// HTTPS origins the app may load resources from.
    #[serde(default)]
    pub resource_domains: Vec<String>,
    /// HTTPS origins the app may frame.
    #[serde(default)]
    pub frame_domains: Vec<String>,
    /// Permitted HTTPS base URI origins.
    #[serde(default)]
    pub base_uri_domains: Vec<String>,
}

/// Tool visibility targets negotiated by an MCP Apps host.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Visible to model tool selection.
    Model,
    /// Visible to the UI app.
    App,
}

/// An HTML resource with validated resource-level CSP metadata.
#[derive(Clone)]
pub struct AppResource {
    contents: ResourceContents,
    descriptor: Resource,
}

impl AppResource {
    /// Construct a resource using explicit, restrictive CSP metadata.
    ///
    /// # Errors
    /// Rejects invalid UI URI, CSP or HTML above the configured byte limit.
    pub fn new(
        uri: ResourceUri,
        name: &str,
        html: &str,
        csp: &Csp,
        max_html_bytes: usize,
    ) -> Result<Self> {
        if html.len() > max_html_bytes {
            return Err(Error::new("size_limit"));
        }
        profile::check("ui", "Csp", &to_json(csp)?)?;
        let meta: MetaObject = from_json(json!({"ui":{"csp":csp}}))?;
        let contents = ResourceContents::text(html, uri.as_str())
            .with_mime_type(APP_MIME_TYPE)
            .with_meta(meta);
        profile::check("ui", "UiResource", &to_json(&contents)?)?;
        let descriptor = Resource::new(uri.into_string(), name)
            .with_mime_type(APP_MIME_TYPE)
            .with_size(html.len() as u64);
        Ok(Self {
            contents,
            descriptor,
        })
    }

    /// Standard resource descriptor for resources/list.
    #[must_use]
    pub const fn descriptor(&self) -> &Resource {
        &self.descriptor
    }

    /// Raw HTML resource, for the human/UI track only.
    #[must_use]
    pub const fn contents(&self) -> &ResourceContents {
        &self.contents
    }

    /// Standard resources/read response with explicit cache hints.
    #[must_use]
    pub fn read(&self, ttl_ms: u64, scope: CacheScope) -> ReadResourceResult {
        ReadResourceResult::new(vec![self.contents.clone()])
            .with_ttl_ms(ttl_ms.min(blitz_protocol::MAX_SAFE_INTEGER))
            .with_cache_scope(scope)
    }

    /// Attach the standard UI resource link to an existing SDK tool,
    /// preserving other metadata. CSP remains solely on the resource.
    ///
    /// # Errors
    /// Rejects invalid tool metadata or visibility settings.
    pub fn link_tool(&self, mut tool: Tool, visibility: &[Visibility]) -> Result<Tool> {
        let meta = tool.meta.get_or_insert_default();
        let mut ui = json!({"resourceUri":self.descriptor.uri});
        if !visibility.is_empty() {
            ui["visibility"] = to_json(&visibility)?;
        }
        meta.insert("ui".into(), ui);
        profile::check("ui", "UiTool", &to_json(&tool)?)?;
        Ok(tool)
    }
}

/// Verify that a dual-track result binds the tool to its HTML resource and
/// keeps the model's compact structuredContent within budget.
///
/// # Errors
/// Rejects invalid resource CSP/tool metadata, URI mismatch, oversized
/// summaries and HTML copied into the model result.
pub fn validate_bundle(bundle: &Value, summary_budget_bytes: usize) -> Result<()> {
    profile::check("ui", "UiBundle", bundle).map_err(|_| Error::new("invalid_ui"))?;
    if bundle["tool"]["_meta"]["ui"]["resourceUri"] != bundle["resource"]["uri"] {
        return Err(Error::new("uri_mismatch"));
    }
    if compact_json(&bundle["result"]["structuredContent"])?.len() > summary_budget_bytes {
        return Err(Error::new("summary_budget"));
    }
    let html = bundle["resource"]["text"]
        .as_str()
        .ok_or(Error::new("invalid_ui"))?;

    if !html.is_empty() && contains_html(&bundle["result"], html) {
        return Err(Error::new("inline_html"));
    }
    Ok(())
}

/// Produce only the model-facing output, validating the corresponding UI
/// resource and tool linkage. HTML is never embedded into the tool result.
///
/// # Errors
/// Rejects a malformed bundle or a summary that violates its byte budget.
pub fn model_summary(
    tool: &Tool,
    app: &AppResource,
    text: &str,
    structured: Value,
    budget_bytes: usize,
) -> Result<CallToolResult> {
    let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
    result.structured_content = Some(structured);
    validate_bundle(
        &json!({"tool":tool,"resource":app.contents(),"result":result}),
        budget_bytes,
    )?;
    Ok(result)
}

fn contains_html(value: &Value, html: &str) -> bool {
    match value {
        Value::String(s) => s.contains(html),
        Value::Array(items) => items.iter().any(|value| contains_html(value, html)),
        Value::Object(items) => items.values().any(|value| contains_html(value, html)),
        _ => false,
    }
}
