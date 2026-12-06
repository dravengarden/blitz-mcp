use crate::{
    MAX_SKILL_BYTES, SkillProvider,
    manifest::{root, verify_bytes, within},
    providers::mime_type,
    validate_manifest,
};
use blitz_protocol::{Error, ResourceUri, Result, SkillUri};
use rmcp::model::{
    CacheScope, GetSkillResult, ListResourcesResult, ListSkillsResult, ReadResourceDirectoryResult,
    ReadResourceResult, Resource, ResourceContents, Skill, SkillResources,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Visibility of a whole skill and all its resources.
#[derive(Clone, PartialEq, Eq)]
pub enum Access {
    /// Visible across authorization contexts.
    Public,
    /// Visible only to these authenticated authorization contexts.
    Principals(BTreeSet<String>),
}

impl Access {
    /// Check access for the whole authorization context supplied by the host.
    #[must_use]
    pub fn permits(&self, principal: &str) -> bool {
        match self {
            Self::Public => true,
            Self::Principals(allowed) => allowed.contains(principal),
        }
    }
}

/// A manifest and its visibility policy, independent of byte storage.
#[derive(Clone)]
pub struct CatalogEntry {
    /// Manifest advertised to authorized callers.
    pub skill: Skill,
    /// Access policy covering the manifest and all associated files.
    pub access: Access,
}

/// A filtered, deterministic metadata snapshot and its SEP-2549 hints.
pub struct CatalogView {
    skills: Vec<Skill>,
    ttl_ms: u64,
    scope: CacheScope,
}

impl CatalogView {
    /// Filter and validate entries for one authenticated context.
    /// Any access-dependent view (even an empty one) is private.
    ///
    /// # Errors
    /// Rejects invalid or duplicate manifests and conflicting overlapping ACLs.
    pub fn new(
        entries: &[CatalogEntry],
        principal: &str,
        tenant_filtered: bool,
        ttl_ms: u64,
    ) -> Result<Self> {
        let mut seen = BTreeSet::new();
        for entry in entries {
            validate_manifest(&entry.skill)?;
            if !seen.insert(entry.skill.uri.as_str()) {
                return Err(Error::new("duplicate_skill"));
            }
        }
        // Nested skill roots may share files. A child must not be readable
        // through an enclosing skill with a different access policy.
        for (index, entry) in entries.iter().enumerate() {
            let entry_root = root(&entry.skill.uri);
            for other in &entries[..index] {
                let other_root = root(&other.skill.uri);
                let overlapping =
                    within(entry_root, &other.skill.uri) || within(other_root, &entry.skill.uri);
                if overlapping && entry.access != other.access {
                    return Err(Error::new("conflicting_access"));
                }
                if overlapping
                    && (matches!(entry.skill.resources, SkillResources::Dynamic)
                        || matches!(other.skill.resources, SkillResources::Dynamic))
                {
                    return Err(Error::new("conflicting_manifest"));
                }
            }
        }
        let mut skills: Vec<_> = entries
            .iter()
            .filter(|entry| entry.access.permits(principal))
            .map(|entry| entry.skill.clone())
            .collect();
        skills.sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
        let private = tenant_filtered || entries.iter().any(|entry| entry.access != Access::Public);
        Ok(Self {
            skills,
            ttl_ms: ttl_ms.min(blitz_protocol::MAX_SAFE_INTEGER),
            scope: if private {
                CacheScope::Private
            } else {
                CacheScope::Public
            },
        })
    }

    /// Return the visible skills in URI order.
    #[must_use]
    pub fn list(&self) -> ListSkillsResult {
        ListSkillsResult::with_all_items(self.skills.clone())
            .with_ttl_ms(self.ttl_ms)
            .with_cache_scope(self.scope)
    }

    /// Return a visible manifest. Hidden and nonexistent skills are
    /// indistinguishable to the caller.
    ///
    /// # Errors
    /// Reports `not_found` if the requested manifest is not visible.
    pub fn get(&self, uri: &SkillUri) -> Result<GetSkillResult> {
        self.skills
            .iter()
            .find(|skill| skill.uri == uri.as_str())
            .map(|skill| {
                GetSkillResult::new(skill.clone())
                    .with_ttl_ms(self.ttl_ms)
                    .with_cache_scope(self.scope)
            })
            .ok_or(Error::new("not_found"))
    }

    /// Cache scope of this view.
    #[must_use]
    pub const fn cache_scope(&self) -> CacheScope {
        self.scope
    }
}

struct Registration {
    provider: Arc<dyn SkillProvider>,
    access: Access,
}

fn provider_resources(provider: &dyn SkillProvider) -> Result<Vec<Resource>> {
    let skill = provider.skill();
    let resources = provider.resources();
    let mut seen = BTreeSet::new();
    for resource in &resources {
        if !within(root(&skill.uri), &resource.uri) || !seen.insert(resource.uri.as_str()) {
            return Err(Error::new("invalid_manifest"));
        }
        if let SkillResources::Files(files) = &skill.resources
            && !files.iter().any(|file| {
                file.uri == resource.uri && resource.size.is_none_or(|size| size == file.size)
            })
        {
            return Err(Error::new("invalid_manifest"));
        }
    }
    if let SkillResources::Files(files) = &skill.resources
        && seen.len() != files.len()
    {
        return Err(Error::new("invalid_manifest"));
    }
    if resources.len() > crate::MAX_SKILL_FILES {
        return Err(Error::new("size_limit"));
    }
    Ok(resources)
}

/// A composable collection of skill providers implementing the SEP-2640
/// list/get/read/directory policies. Registration is separate from serving.
#[derive(Clone)]
pub struct Catalog {
    entries: Vec<Arc<Registration>>,
    ttl_ms: u64,
    tenant_filtered: bool,
    directory_read: bool,
}

impl Catalog {
    /// Configure cache hints and whether directory reads are offered.
    #[must_use]
    pub fn new(ttl_ms: u64, tenant_filtered: bool, directory_read: bool) -> Self {
        Self {
            entries: Vec::new(),
            ttl_ms: ttl_ms.min(blitz_protocol::MAX_SAFE_INTEGER),
            tenant_filtered,
            directory_read,
        }
    }

    /// Add a provider under a whole-skill access policy.
    ///
    /// # Errors
    /// Rejects invalid, duplicate or access-conflicting manifests.
    pub fn add(&mut self, provider: impl SkillProvider + 'static, access: Access) -> Result<()> {
        provider_resources(&provider)?;
        let mut entries = self.metadata();
        entries.push(CatalogEntry {
            skill: provider.skill().clone(),
            access: access.clone(),
        });
        CatalogView::new(&entries, "", self.tenant_filtered, self.ttl_ms)?;
        // Overlapping static manifests must describe the same bytes.
        if let SkillResources::Files(files) = &provider.skill().resources {
            for existing in &self.entries {
                if let SkillResources::Files(previous) = &existing.provider.skill().resources {
                    for file in files {
                        if previous.iter().any(|p| p.uri == file.uri && p != file) {
                            return Err(Error::new("conflicting_manifest"));
                        }
                    }
                }
            }
        }
        self.entries.push(Arc::new(Registration {
            provider: Arc::new(provider),
            access,
        }));
        Ok(())
    }

    fn metadata(&self) -> Vec<CatalogEntry> {
        self.entries
            .iter()
            .map(|entry| CatalogEntry {
                skill: entry.provider.skill().clone(),
                access: entry.access.clone(),
            })
            .collect()
    }

    /// Build the current filtered manifest view.
    ///
    /// # Errors
    /// Returns an error if any provider's metadata is invalid.
    pub fn view(&self, principal: &str) -> Result<CatalogView> {
        CatalogView::new(
            &self.metadata(),
            principal,
            self.tenant_filtered,
            self.ttl_ms,
        )
    }

    /// Handler for skills/list.
    ///
    /// # Errors
    /// Returns an error if provider metadata is invalid.
    pub fn list(&self, principal: &str) -> Result<ListSkillsResult> {
        Ok(self.view(principal)?.list())
    }

    /// Handler for skills/get.
    ///
    /// # Errors
    /// Returns `not_found` for absent/hidden entries or invalid metadata.
    pub fn get(&self, principal: &str, uri: &SkillUri) -> Result<GetSkillResult> {
        self.view(principal)?.get(uri)
    }

    /// Handler for resources/read. Static bytes are verified against their
    /// manifest before returning; dynamic output is always privately cached.
    ///
    /// # Errors
    /// Returns `not_found` for absent/hidden resources, or an integrity error.
    pub fn read(&self, principal: &str, uri: &ResourceUri) -> Result<ReadResourceResult> {
        let view = self.view(principal)?;
        let uri = uri.as_str();
        for entry in &self.entries {
            let skill = entry.provider.skill();
            if !entry.access.permits(principal) || !within(root(&skill.uri), uri) {
                continue;
            }
            let expected = match &skill.resources {
                SkillResources::Files(files) => {
                    let Some(file) = files.iter().find(|file| file.uri == uri) else {
                        continue;
                    };
                    Some(file)
                }
                SkillResources::Dynamic => None,
                _ => return Err(Error::new("invalid_manifest")),
            };
            let Some(bytes) = entry.provider.read(principal, uri)? else {
                if expected.is_some() {
                    return Err(Error::new("invalid_contents"));
                }
                continue;
            };
            if bytes.len() > MAX_SKILL_BYTES {
                return Err(Error::new("size_limit"));
            }
            if let Some(expected) = expected {
                verify_bytes(skill, expected, &bytes)?;
            }
            let mime = mime_type(uri);
            let contents = if mime.starts_with("text/") || mime == "application/json" {
                match std::str::from_utf8(&bytes) {
                    Ok(text) => ResourceContents::text(text, uri),
                    Err(_) => blob_contents(&bytes, uri),
                }
            } else {
                blob_contents(&bytes, uri)
            }
            .with_mime_type(mime);
            let scope = if expected.is_none() {
                CacheScope::Private
            } else {
                view.scope
            };
            let ttl = if expected.is_none() { 0 } else { self.ttl_ms };
            return Ok(ReadResourceResult::new(vec![contents])
                .with_ttl_ms(ttl)
                .with_cache_scope(scope));
        }
        Err(Error::new("not_found"))
    }

    /// Whether resources/directory/read should be advertised.
    #[must_use]
    pub const fn directory_read_enabled(&self) -> bool {
        self.directory_read
    }

    /// Handler for resources/list: visible entrypoints only.
    ///
    /// # Errors
    /// Returns an error for invalid provider metadata.
    pub fn list_resources(&self, principal: &str) -> Result<ListResourcesResult> {
        let view = self.view(principal)?;
        let resources = view
            .skills
            .iter()
            .map(|skill| Resource::new(&skill.uri, skill.name()).with_mime_type("text/markdown"))
            .collect();
        Ok(ListResourcesResult::with_all_items(resources)
            .with_ttl_ms(self.ttl_ms)
            .with_cache_scope(view.scope))
    }

    /// Handler for resources/directory/read: list only direct children, with
    /// implicit directory descriptors derived from visible file paths.
    ///
    /// # Errors
    /// Rejects disabled, absent, or non-directory resources.
    pub fn directory(
        &self,
        principal: &str,
        uri: &ResourceUri,
    ) -> Result<ReadResourceDirectoryResult> {
        if !self.directory_read {
            return Err(Error::new("unsupported"));
        }
        let view = self.view(principal)?;
        let mut resources = BTreeMap::new();
        for entry in self
            .entries
            .iter()
            .filter(|entry| entry.access.permits(principal))
        {
            let skill_root = root(&entry.provider.skill().uri);
            for resource in provider_resources(entry.provider.as_ref())? {
                if !within(skill_root, &resource.uri) {
                    return Err(Error::new("invalid_manifest"));
                }
                let mut parent = root(&resource.uri);
                while parent.len() >= skill_root.len() {
                    let name = parent.rsplit('/').next().unwrap_or(parent);
                    resources.entry(parent.to_owned()).or_insert_with(|| {
                        Resource::new(parent, name).with_mime_type("inode/directory")
                    });
                    if parent == skill_root {
                        break;
                    }
                    parent = root(parent);
                }
                resources.insert(resource.uri.clone(), resource);
            }
        }
        let parent = resources
            .get(uri.as_str().trim_end_matches('/'))
            .ok_or(Error::new("not_found"))?;
        let mime = parent.mime_type.clone().unwrap_or_default();
        directory_children(
            true,
            &mime,
            uri.as_str(),
            &resources.into_values().collect::<Vec<_>>(),
            self.ttl_ms,
            view.scope,
        )
    }
}

fn blob_contents(bytes: &[u8], uri: &str) -> ResourceContents {
    // Use the SDK's binary resource constructor via the normal wire type.
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    ResourceContents::blob(STANDARD.encode(bytes), uri)
}

/// Project a validated directory resource into the direct-children listing.
///
/// # Errors
/// Returns unsupported if directory reads are disabled, or `not_directory`
/// when the supplied parent is not an inode/directory resource.
pub fn directory_children(
    enabled: bool,
    mime: &str,
    uri: &str,
    resources: &[Resource],
    ttl_ms: u64,
    scope: CacheScope,
) -> Result<ReadResourceDirectoryResult> {
    if !enabled {
        return Err(Error::new("unsupported"));
    }
    if mime != "inode/directory" {
        return Err(Error::new("not_directory"));
    }
    let prefix = format!("{}/", uri.trim_end_matches('/'));
    let mut children: Vec<_> = resources
        .iter()
        .filter(|resource| {
            resource
                .uri
                .strip_prefix(&prefix)
                .is_some_and(|path| !path.is_empty() && !path.contains('/'))
        })
        .cloned()
        .collect();
    children.sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
    Ok(ListResourcesResult::with_all_items(children)
        .with_ttl_ms(ttl_ms.min(blitz_protocol::MAX_SAFE_INTEGER))
        .with_cache_scope(scope))
}
