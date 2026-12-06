//! Stateless discovery, machine-readable server descriptions and tool catalogs.
//!
//! The SDK handles transport and RPC dispatch. These helpers prepare and
//! validate the released discovery result, public documents and HTTP routing
//! mirrors without mandatory endpoints or tool names.

use blitz_protocol::{Error, ResourceUri, Result, compact_json, from_json, profile, to_json};
use fluent_uri::Uri;
use http::{HeaderMap, HeaderName, HeaderValue};
use rmcp::model::{
    CacheScope, DiscoverResult, JsonObject, ListToolsResult, ProtocolVersion, ServerConfig, Tool,
};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

/// SEP-2127 Server Card media type.
pub const SERVER_CARD_MEDIA_TYPE: &str = "application/mcp-server-card+json";
/// Well-known host-relative AI Catalog path.
pub const AI_CATALOG_PATH: &str = "/.well-known/ai-catalog.json";
/// Server Card schema identifier.
pub const SERVER_CARD_SCHEMA: &str =
    "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json";
/// MCP Registry server.json schema identifier.
pub const REGISTRY_SCHEMA: &str =
    "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json";

/// Generate a released server/discover response with explicit finite hints.
///
/// # Errors
/// Rejects invalid or preview-only capabilities.
pub fn discover(info: ServerConfig, ttl_ms: u64, scope: CacheScope) -> Result<DiscoverResult> {
    let result = DiscoverResult::from_server_info(vec![ProtocolVersion::V_2026_07_28], info)
        .with_ttl_ms(ttl_ms)
        .with_cache_scope(scope);
    validate_discovery(&result)?;
    Ok(result)
}

/// Validate peer discovery against the released profile without any fallback.
///
/// # Errors
/// Rejects unsupported revisions, capabilities or result shapes.
pub fn validate_discovery(result: &DiscoverResult) -> Result<()> {
    blitz_protocol::validate_server_capabilities(&result.capabilities)
        .and_then(|()| profile::check("core", "DiscoverResult", &to_json(result)?))
        .map_err(|_| Error::new("invalid_discovery"))
}

macro_rules! document {
    ($type:ident, $def:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, PartialEq)]
        pub struct $type(Value);

        impl $type {
            /// Validate an authored or fetched document without dropping fields.
            ///
            /// # Errors
            /// Rejects a document outside the released discovery profile.
            pub fn new(value: Value) -> Result<Self> {
                profile::check("discovery", $def, &value)?;
                // Apply the stable extension boundary to remote settings too.
                if let Some(remotes) = value["remotes"].as_array() {
                    for remote in remotes {
                        if let Some(extensions) = remote.get("extensionsInfo") {
                            profile::check("core", "Extensions", extensions)?;
                        }
                    }
                }
                Ok(Self(value))
            }

            /// Borrow the validated document.
            #[must_use]
            pub const fn as_json(&self) -> &Value {
                &self.0
            }

            /// Emit deterministic compact UTF-8 JSON.
            ///
            /// # Errors
            /// Returns an error on serialization failure.
            pub fn emit(&self) -> Result<Vec<u8>> {
                compact_json(&self.0)
            }
        }
    };
}

document!(
    ServerCard,
    "ServerCard",
    "Validated remote SEP-2127 Server Card."
);
document!(AiCatalog, "AiCatalog", "Validated domain-wide AI Catalog.");
document!(
    RegistryServer,
    "RegistryServer",
    "Validated MCP Registry server.json document."
);

impl ServerCard {
    /// Construct a minimal modern Streamable HTTP Server Card.
    ///
    /// # Errors
    /// Rejects an invalid name, version, description or remote URL.
    pub fn remote(name: &str, version: &str, description: &str, url: &str) -> Result<Self> {
        Self::new(
            json!({"$schema":SERVER_CARD_SCHEMA,"name":name,"description":description,
            "version":version,"remotes":[{"type":"streamable-http","url":url,"supportedProtocolVersions":[blitz_protocol::VERSION]}]}),
        )
    }
}

impl AiCatalog {
    /// Construct an AI Catalog referencing Server Card URLs or inline cards.
    ///
    /// # Errors
    /// Rejects malformed or ambiguous entries.
    pub fn entries(entries: Vec<Value>) -> Result<Self> {
        let mut wire = json!({"specVersion":"1.0"});
        wire["entries"] = Value::Array(entries);
        let document = Self::new(wire)?;
        for entry in document.0["entries"].as_array().into_iter().flatten() {
            if let Some(card) = entry.get("data") {
                ServerCard::new(card.clone())?;
            }
        }
        Ok(document)
    }
}

impl RegistryServer {
    /// Construct a minimal Registry manifest for a Streamable HTTP remote.
    ///
    /// # Errors
    /// Rejects invalid registry metadata.
    pub fn remote(name: &str, version: &str, description: &str, url: &str) -> Result<Self> {
        Self::new(
            json!({"$schema":REGISTRY_SCHEMA,"name":name,"description":description,"version":version,
            "remotes":[{"type":"streamable-http","url":url}]}),
        )
    }
}

/// Derive the Server Card URL adjacent to a remote MCP endpoint.
///
/// # Errors
/// Rejects a non-HTTPS remote, query/fragment or invalid URI.
pub fn server_card_url(mcp_url: &str) -> Result<ResourceUri> {
    let uri = Uri::parse(mcp_url).map_err(|_| Error::new("invalid_uri"))?;
    if uri.scheme().as_str() != "https"
        || uri.authority().is_none()
        || uri.query().is_some()
        || uri.fragment().is_some()
    {
        return Err(Error::new("invalid_uri"));
    }
    ResourceUri::new(format!("{}/server-card", mcp_url.trim_end_matches('/')))
}

/// Derive the domain-wide AI Catalog URL from a remote MCP endpoint.
///
/// # Errors
/// Rejects a non-HTTPS or invalid URI.
pub fn ai_catalog_url(mcp_url: &str) -> Result<ResourceUri> {
    let uri = Uri::parse(mcp_url).map_err(|_| Error::new("invalid_uri"))?;
    if uri.scheme().as_str() != "https" {
        return Err(Error::new("invalid_uri"));
    }
    let authority = uri.authority().ok_or(Error::new("invalid_uri"))?;
    ResourceUri::new(format!("https://{}{AI_CATALOG_PATH}", authority.as_str()))
}

/// Generate an application JSON Schema using Schemars Draft 2020-12.
/// Useful for passing into the SDK Tool constructor.
///
/// # Errors
/// Rejects non-object or invalid application schema output.
pub fn application_schema<T: JsonSchema>() -> Result<Arc<JsonObject>> {
    let schema = SchemaSettings::draft2020_12()
        .into_generator()
        .into_root_schema_for::<T>();
    let value = to_json(&schema)?;
    profile::application_schema(&value)?;
    let object = value.as_object().ok_or(Error::new("invalid_schema"))?;
    Ok(Arc::new(object.clone()))
}

/// An immutable name-sorted tool catalog and its exact schema byte cost.
#[derive(Clone)]
pub struct ToolCatalog {
    tools: Vec<Tool>,
    schema_bytes: usize,
}

impl ToolCatalog {
    /// Validate, sort and enforce the inclusive total input/output schema
    /// byte budget, independent of descriptions.
    ///
    /// # Errors
    /// Rejects duplicate names, invalid schemas and excess schema bytes.
    pub fn new(mut tools: Vec<Tool>, budget_bytes: usize) -> Result<Self> {
        tools.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        if tools.windows(2).any(|pair| pair[0].name == pair[1].name) {
            return Err(Error::new("duplicate_name"));
        }
        let mut schema_bytes = 0usize;
        for tool in &tools {
            let wire = to_json(tool)?;
            profile::check("core", "Tool", &wire).map_err(|_| Error::new("invalid_schema"))?;
            for schema in ["inputSchema", "outputSchema"]
                .into_iter()
                .filter_map(|key| wire.get(key))
            {
                profile::application_schema(schema)?;
                schema_bytes = schema_bytes
                    .checked_add(compact_json(schema)?.len())
                    .ok_or(Error::new("schema_budget"))?;
                if schema_bytes > budget_bytes {
                    return Err(Error::new("schema_budget"));
                }
            }
        }
        Ok(Self {
            tools,
            schema_bytes,
        })
    }

    /// Parse raw tool definitions before SDK conversion, preserving strict
    /// application schema validation even for SDK-lenient fields.
    ///
    /// # Errors
    /// Rejects malformed tools, duplicate names or an exceeded budget.
    pub fn from_wire(values: &[Value], budget_bytes: usize) -> Result<Self> {
        let mut names = BTreeSet::new();
        let mut tools = Vec::with_capacity(values.len());
        for value in values {
            profile::check("core", "Tool", value).map_err(|_| Error::new("invalid_schema"))?;
            let name = value["name"].as_str().ok_or(Error::new("invalid_schema"))?;
            if !names.insert(name) {
                return Err(Error::new("duplicate_name"));
            }
            tools.push(from_json(value.clone()).map_err(|_| Error::new("invalid_schema"))?);
        }
        Self::new(tools, budget_bytes)
    }

    /// Deterministically sorted definitions.
    #[must_use]
    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }

    /// Combined compact serialization size of input and output schemas.
    #[must_use]
    pub const fn schema_bytes(&self) -> usize {
        self.schema_bytes
    }

    /// Build the tools/list handler response.
    #[must_use]
    pub fn list(&self, ttl_ms: u64, scope: CacheScope) -> ListToolsResult {
        ListToolsResult::with_all_items(self.tools.clone())
            .with_ttl_ms(ttl_ms.min(blitz_protocol::MAX_SAFE_INTEGER))
            .with_cache_scope(scope)
    }

    /// Lookup a tool definition by name for SDK validation hooks.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools
            .binary_search_by(|tool| tool.name.as_ref().cmp(name))
            .ok()
            .map(|i| &self.tools[i])
    }
}

/// Routing headers derived from the JSON-RPC body, never treated as
/// authorization evidence. The SDK also emits core routing headers on HTTP.
#[derive(Clone, PartialEq, Eq)]
pub struct RoutingHeaders {
    method: String,
    name: Option<String>,
}

impl RoutingHeaders {
    /// Derive required mirrors from the released request body.
    ///
    /// # Errors
    /// Rejects invalid request metadata, method or required routing name.
    pub fn for_request(request: &Value) -> Result<Self> {
        if request["jsonrpc"] != "2.0" || request.get("id").is_none() {
            return Err(Error::new("invalid_request"));
        }
        profile::check("core", "RequestMetaObject", &request["params"]["_meta"])?;
        let method = request["method"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(Error::new("invalid_request"))?;
        let field = match method {
            "tools/call" | "prompts/get" => Some("name"),
            "resources/read" | "skills/get" | "resources/directory/read" => Some("uri"),
            "tasks/get" | "tasks/update" | "tasks/cancel" => Some("taskId"),
            _ => None,
        };
        let name = field
            .map(|field| {
                request["params"][field]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .ok_or(Error::new("invalid_request"))
            })
            .transpose()?;
        Ok(Self {
            method: method.into(),
            name,
        })
    }

    /// The case-insensitive header names and their decoded wire values.
    #[must_use]
    pub fn as_json(&self) -> Value {
        let mut value =
            json!({"Mcp-Method":self.method,"Mcp-Protocol-Version":blitz_protocol::VERSION});
        if let Some(name) = &self.name {
            value["Mcp-Name"] = json!(name);
        }
        value
    }

    /// Build HTTP headers, using SEP-2243 base64 framing for values that
    /// cannot be transported losslessly as ordinary HTTP field values.
    ///
    /// # Errors
    /// Rejects a malformed routing header.
    pub fn to_http(&self) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        insert_header(&mut headers, "mcp-method", &self.method)?;
        insert_header(
            &mut headers,
            "mcp-protocol-version",
            blitz_protocol::VERSION,
        )?;
        if let Some(name) = &self.name {
            insert_header(&mut headers, "mcp-name", name)?;
        }
        Ok(headers)
    }

    /// Verify decoded mirrors against the body, rejecting missing, duplicate
    /// or inappropriate routing names. Other application headers are ignored.
    ///
    /// # Errors
    /// Reports `header_mismatch` when the received mirrors disagree.
    pub fn verify(&self, headers: &HeaderMap) -> Result<()> {
        let mismatch = Error::new("header_mismatch");
        for (name, expected) in [
            ("mcp-method", Some(self.method.as_str())),
            ("mcp-protocol-version", Some(blitz_protocol::VERSION)),
            ("mcp-name", self.name.as_deref()),
        ] {
            let mut values = headers.get_all(name).iter();
            let actual = values
                .next()
                .map(decode_header)
                .transpose()
                .map_err(|_| mismatch)?;
            if actual.as_deref() != expected || values.next().is_some() {
                return Err(mismatch);
            }
        }
        Ok(())
    }
}

fn insert_header(headers: &mut HeaderMap, name: &'static str, value: &str) -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let encoded = if value.bytes().any(|b| !(0x20..=0x7e).contains(&b))
        || value.starts_with(' ')
        || value.ends_with(' ')
        || value.starts_with("=?base64?")
    {
        format!("=?base64?{}?=", STANDARD.encode(value))
    } else {
        value.to_owned()
    };
    let value = HeaderValue::from_str(&encoded).map_err(|_| Error::new("invalid_header"))?;
    headers.insert(HeaderName::from_static(name), value);
    Ok(())
}

fn decode_header(value: &HeaderValue) -> Result<String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let err = Error::new("invalid_header");
    let value = value.to_str().map_err(|_| err)?;
    if let Some(inner) = value
        .strip_prefix("=?base64?")
        .and_then(|s| s.strip_suffix("?="))
    {
        return String::from_utf8(STANDARD.decode(inner).map_err(|_| err)?).map_err(|_| err);
    }
    Ok(value.to_owned())
}
