use crate::CacheHint;
use blitz_protocol::{
    Error, ResourceUri, Result, decode_contents, profile, safe_relative, to_json,
};
use fluent_uri::Uri;
use percent_encoding::percent_decode_str;
use rmcp::model::{
    CacheScope, ListResourceTemplatesResult, ListResourcesResult, ReadResourceResult, Resource,
    ResourceContents, ResourceTemplate,
};
use serde_json::Value;
use std::{collections::BTreeMap, io::Read, sync::Arc};
use uri_template_core::{BTreeValues, UriTemplate, deserialize_owned_value};

/// A URI root and an inclusive raw-byte bound, checked before provider access.
#[derive(Clone)]
pub struct ResourceGuard {
    root: ResourceUri,
    max_bytes: usize,
}

impl ResourceGuard {
    /// Configure a root without query or fragment components.
    ///
    /// # Errors
    /// Rejects malformed/unsafe root URIs.
    pub fn new(root: ResourceUri, max_bytes: usize) -> Result<Self> {
        let parsed = Uri::parse(root.as_str()).map_err(|_| Error::new("invalid_uri"))?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(Error::new("invalid_uri"));
        }
        let path = percent_decode_str(parsed.path().as_str())
            .decode_utf8()
            .map_err(|_| Error::new("invalid_uri"))?;
        let relative = path.trim_matches('/');
        if !relative.is_empty() && !safe_relative(relative) {
            return Err(Error::new("invalid_uri"));
        }
        Ok(Self { root, max_bytes })
    }

    /// Validate the original, not normalized, URI path. Decode exactly once;
    /// providers must not reinterpret the decoded string as another URI.
    ///
    /// # Errors
    /// Rejects a changed scheme/authority or a path outside the root.
    pub fn check_uri(&self, uri: &ResourceUri) -> Result<()> {
        let root = Uri::parse(self.root.as_str()).map_err(|_| Error::new("invalid_uri"))?;
        let uri = Uri::parse(uri.as_str()).map_err(|_| Error::new("invalid_uri"))?;
        if root.scheme() != uri.scheme()
            || root.authority().map(|a| a.as_str()) != uri.authority().map(|a| a.as_str())
        {
            return Err(Error::new("scheme_or_authority"));
        }
        let root_path = percent_decode_str(root.path().as_str())
            .decode_utf8()
            .map_err(|_| Error::new("outside_root"))?;
        let path = percent_decode_str(uri.path().as_str())
            .decode_utf8()
            .map_err(|_| Error::new("outside_root"))?;
        let prefix = format!("{}/", root_path.trim_end_matches('/'));
        if !path.strip_prefix(&prefix).is_some_and(safe_relative) {
            return Err(Error::new("outside_root"));
        }
        Ok(())
    }

    /// Validate path and raw-byte size for either content representation.
    ///
    /// # Errors
    /// Rejects out-of-root paths, malformed content or excess bytes.
    pub fn check(&self, uri: &ResourceUri, contents: &Value) -> Result<()> {
        self.check_uri(uri)?;
        decode_contents(contents, self.max_bytes)?;
        Ok(())
    }

    /// Inclusive raw-byte limit passed to application readers.
    #[must_use]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }
}

/// Read a streaming byte source with an inclusive size limit.
/// Provider implementations can use this helper before building SDK text or
/// blob contents. No truncated resource is returned.
///
/// # Errors
/// Rejects read failures or a source that exceeds the configured bound.
pub fn read_bounded(reader: impl Read, max_bytes: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::new("storage"))?;
    if bytes.len() > max_bytes {
        return Err(Error::new("size_limit"));
    }
    Ok(bytes)
}

/// RFC 6570 variables: scalars, lists and associative objects.
pub type TemplateBindings = BTreeMap<String, Value>;

fn expand(parsed: &UriTemplate, bindings: &TemplateBindings) -> Result<ResourceUri> {
    let mut vars = BTreeValues::new();
    for (name, value) in bindings {
        if !value.is_null() {
            vars.insert(
                name.as_str(),
                deserialize_owned_value(value.clone())
                    .map_err(|_| Error::new("invalid_template_binding"))?,
            );
        }
    }
    let uri = parsed
        .expand(&vars)
        .map_err(|_| Error::new("invalid_template_binding"))?;
    ResourceUri::new(uri)
}

/// Expand a complete RFC 6570 URI template, preserving URI encoding.
///
/// # Errors
/// Rejects malformed templates, unsupported values or invalid expanded URIs.
pub fn expand_template(template: &str, bindings: &TemplateBindings) -> Result<ResourceUri> {
    let parsed =
        UriTemplate::new(template.to_owned()).map_err(|_| Error::new("invalid_template"))?;
    expand(&parsed, bindings)
}

/// How a resource was matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    /// Exact registered resource URI.
    Static,
    /// Exact expansion of an RFC 6570 template.
    Template,
}

/// A resolved resource and its sharing/retention hints.
pub struct ResolvedResource {
    /// Selected route kind.
    pub route: RouteKind,
    /// SDK resource representation.
    pub contents: ResourceContents,
    /// Cache hint for this response.
    pub hint: CacheHint,
}

impl ResolvedResource {
    /// Convert to the ordinary SDK resources/read result.
    #[must_use]
    pub fn into_result(self) -> ReadResourceResult {
        ReadResourceResult::new(vec![self.contents])
            .with_ttl_ms(self.hint.ttl_ms)
            .with_cache_scope(self.hint.cache_scope)
    }
}

#[derive(Clone)]
struct StaticRoute {
    descriptor: Resource,
    contents: ResourceContents,
    hint: CacheHint,
}

type Bind = dyn Fn(&ResourceUri, &str) -> Result<Option<TemplateBindings>> + Send + Sync;
type ReadTemplate =
    dyn Fn(&TemplateBindings, &str, usize) -> Result<(ResourceContents, CacheHint)> + Send + Sync;

struct TemplateRoute {
    descriptor: ResourceTemplate,
    parsed: UriTemplate,
    bind: Box<Bind>,
    read: Box<ReadTemplate>,
}

/// Static routes and registered template providers, with explicit containment
/// and byte policies. Static URI matching has precedence over templates.
#[derive(Clone)]
pub struct ResourceRouter {
    guard: ResourceGuard,
    static_routes: BTreeMap<ResourceUri, StaticRoute>,
    templates: Vec<Arc<TemplateRoute>>,
}

impl ResourceRouter {
    /// Create an empty resource router beneath a configured URI root.
    #[must_use]
    pub fn new(guard: ResourceGuard) -> Self {
        Self {
            guard,
            static_routes: BTreeMap::new(),
            templates: Vec::new(),
        }
    }

    /// Register one resource with its content and cache hint.
    ///
    /// # Errors
    /// Rejects invalid/duplicate URIs, mismatched descriptors or byte bounds.
    pub fn add_static(
        &mut self,
        descriptor: Resource,
        contents: ResourceContents,
        hint: CacheHint,
    ) -> Result<()> {
        let uri = ResourceUri::new(&descriptor.uri)?;
        let json = to_json(&contents)?;
        if json["uri"] != descriptor.uri {
            return Err(Error::new("uri_mismatch"));
        }
        self.guard.check(&uri, &json)?;
        profile::check("core", "Resource", &to_json(&descriptor)?)?;
        if self.static_routes.contains_key(&uri) {
            return Err(Error::new("duplicate_uri"));
        }
        self.static_routes.insert(
            uri,
            StaticRoute {
                descriptor,
                contents,
                hint,
            },
        );
        Ok(())
    }

    /// Register a template with an application binding resolver and a reader.
    /// RFC 6570 expansion is not generally invertible (e.g. composite values
    /// and prefix modifiers). The resolver proposes bindings, which must
    /// expand to the precise request URI before the reader is invoked.
    /// The reader receives the inclusive raw-byte limit.
    ///
    /// # Errors
    /// Rejects invalid templates or duplicate descriptors.
    pub fn add_template(
        &mut self,
        descriptor: ResourceTemplate,
        bind: impl Fn(&ResourceUri, &str) -> Result<Option<TemplateBindings>> + Send + Sync + 'static,
        read: impl Fn(&TemplateBindings, &str, usize) -> Result<(ResourceContents, CacheHint)>
        + Send
        + Sync
        + 'static,
    ) -> Result<()> {
        profile::check("core", "ResourceTemplate", &to_json(&descriptor)?)?;
        let parsed = UriTemplate::new(descriptor.uri_template.clone())
            .map_err(|_| Error::new("invalid_template"))?;
        if self
            .templates
            .iter()
            .any(|route| route.descriptor.uri_template == descriptor.uri_template)
        {
            return Err(Error::new("duplicate_uri"));
        }
        self.templates.push(Arc::new(TemplateRoute {
            descriptor,
            parsed,
            bind: Box::new(bind),
            read: Box::new(read),
        }));
        Ok(())
    }

    /// Register a template instance with known bindings and immutable content.
    ///
    /// # Errors
    /// Rejects invalid templates, bindings, content or path/byte constraints.
    pub fn add_bound_template(
        &mut self,
        descriptor: ResourceTemplate,
        bindings: TemplateBindings,
        contents: ResourceContents,
        hint: CacheHint,
    ) -> Result<()> {
        let uri = expand_template(&descriptor.uri_template, &bindings)?;
        let json = to_json(&contents)?;
        if json["uri"] != uri.as_str() {
            return Err(Error::new("uri_mismatch"));
        }
        self.guard.check(&uri, &json)?;
        self.add_template(
            descriptor,
            move |requested, _| Ok((requested == &uri).then(|| bindings.clone())),
            move |_, _, _| Ok((contents.clone(), hint)),
        )
    }

    /// Resolve one request, rechecking the path before provider callbacks
    /// and validating all returned content before release.
    ///
    /// # Errors
    /// Returns `not_found`, provider errors, mismatched URI or guard violations.
    pub fn resolve(&self, uri: &ResourceUri, principal: &str) -> Result<ResolvedResource> {
        self.guard.check_uri(uri)?;
        if let Some(route) = self.static_routes.get(uri) {
            return Ok(ResolvedResource {
                route: RouteKind::Static,
                contents: route.contents.clone(),
                hint: route.hint,
            });
        }
        for route in &self.templates {
            let Some(bindings) = (route.bind)(uri, principal)? else {
                continue;
            };
            if expand(&route.parsed, &bindings)? != *uri {
                continue;
            }
            let (contents, mut hint) = (route.read)(&bindings, principal, self.guard.max_bytes())?;
            let json = to_json(&contents)?;
            if json["uri"] != uri.as_str() {
                return Err(Error::new("uri_mismatch"));
            }
            self.guard.check(uri, &json)?;
            // Dynamic providers receive a principal; never share their output
            // across authorization contexts by default.
            hint.cache_scope = CacheScope::Private;
            return Ok(ResolvedResource {
                route: RouteKind::Template,
                contents,
                hint,
            });
        }
        Err(Error::new("not_found"))
    }

    /// Handler for resources/read.
    ///
    /// # Errors
    /// Returns a refusal if the resource cannot be resolved.
    pub fn read(&self, uri: &ResourceUri, principal: &str) -> Result<ReadResourceResult> {
        Ok(self.resolve(uri, principal)?.into_result())
    }

    /// Exact registered resource descriptors, sorted by URI.
    #[must_use]
    pub fn list(&self, hint: CacheHint) -> ListResourcesResult {
        ListResourcesResult::with_all_items(
            self.static_routes
                .values()
                .map(|route| route.descriptor.clone())
                .collect(),
        )
        .with_ttl_ms(hint.ttl_ms)
        .with_cache_scope(hint.cache_scope)
    }

    /// Registered template descriptors, sorted by template.
    #[must_use]
    pub fn list_templates(&self, hint: CacheHint) -> ListResourceTemplatesResult {
        let mut templates: Vec<_> = self
            .templates
            .iter()
            .map(|route| route.descriptor.clone())
            .collect();
        templates.sort_unstable_by(|a, b| a.uri_template.cmp(&b.uri_template));
        ListResourceTemplatesResult::with_all_items(templates)
            .with_ttl_ms(hint.ttl_ms)
            .with_cache_scope(hint.cache_scope)
    }
}
