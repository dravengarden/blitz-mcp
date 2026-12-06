use crate::{
    MAX_SKILL_BYTES, MAX_SKILL_FILES, manifest,
    manifest::{root, skill_file_uri, within},
    validate_manifest,
};
use blitz_protocol::{Error, Result, SkillUri, safe_relative};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use rmcp::model::{Resource, Skill, SkillFrontmatter, SkillResources};
use std::{collections::BTreeMap, io::Read, path::Path, sync::Arc};

/// One skill and its backing bytes. Implementations must be thread-safe.
/// Generated resources may depend on the authenticated principal.
pub trait SkillProvider: Send + Sync {
    /// The advertised manifest or dynamic marker.
    fn skill(&self) -> &Skill;

    /// Read one file by exact resource URI.
    ///
    /// # Errors
    /// Returns an error on provider failure or exceeded limits.
    fn read(&self, principal: &str, uri: &str) -> Result<Option<Vec<u8>>>;

    /// File resource descriptors used to build directory listings.
    fn resources(&self) -> Vec<Resource>;
}

/// An immutable provider over embedded or already loaded bytes.
#[derive(Clone)]
pub struct EmbeddedProvider {
    skill: Skill,
    files: Arc<BTreeMap<String, Vec<u8>>>,
}

impl EmbeddedProvider {
    /// Snapshot embedded files and construct their complete manifest.
    ///
    /// # Errors
    /// Rejects invalid paths, metadata or manifest limits.
    pub fn new(skill_path: &str, files: BTreeMap<String, Vec<u8>>) -> Result<Self> {
        let skill = manifest(skill_path, &files)?;
        let files = files
            .into_iter()
            .map(|(path, bytes)| Ok((skill_file_uri(skill_path, &path)?, bytes)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        Ok(Self {
            skill,
            files: Arc::new(files),
        })
    }
}

impl SkillProvider for EmbeddedProvider {
    fn skill(&self) -> &Skill {
        &self.skill
    }

    fn read(&self, _principal: &str, uri: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.files.get(uri).cloned())
    }

    fn resources(&self) -> Vec<Resource> {
        self.files
            .iter()
            .map(|(uri, bytes)| {
                Resource::new(uri, uri.rsplit('/').next().unwrap_or(uri))
                    .with_size(bytes.len() as u64)
                    .with_mime_type(mime_type(uri))
            })
            .collect()
    }
}

pub(crate) fn mime_type(uri: &str) -> &'static str {
    match uri.rsplit('.').next() {
        Some("md") => "text/markdown",
        Some("txt") => "text/plain",
        Some("json") => "application/json",
        Some("html") => "text/html",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// A directory-backed immutable snapshot; disk changes require an explicit
/// reload. All descendant files (including nested skill files) are hashed.
#[derive(Clone)]
pub struct DirectoryProvider(EmbeddedProvider);

impl DirectoryProvider {
    /// Load a skill beneath a trusted root. Every path component is opened
    /// relative to a capability directory without following symlinks.
    /// Non-regular entries, overlarge files and excessive nesting fail closed.
    /// Perform this blocking I/O off async executor threads.
    ///
    /// # Errors
    /// Returns an error for unreadable/unsafe directories or invalid skills.
    pub fn load(root: &Path, skill_path: &str) -> Result<Self> {
        if !safe_relative(skill_path) {
            return Err(Error::new("invalid_skill"));
        }
        let mut dir =
            Dir::open_ambient_dir(root, ambient_authority()).map_err(|_| Error::new("storage"))?;
        for segment in skill_path.split('/') {
            dir = dir
                .open_dir_nofollow(segment)
                .map_err(|_| Error::new("storage"))?;
        }
        let mut files = BTreeMap::new();
        let mut total = 0;
        let mut visited = 0;
        collect(&dir, "", &mut files, &mut total, &mut visited, 0)?;
        Ok(Self(EmbeddedProvider::new(skill_path, files)?))
    }

    /// Load all nested skill entrypoints inside a root, using an explicit
    /// collection bound. A malformed skill or unsupported entry aborts the
    /// operation rather than silently omitting part of a manifest.
    ///
    /// # Errors
    /// Returns an error for an incomplete collection or exceeded bounds.
    pub fn collection(root: &Path, max_entries: usize) -> Result<Vec<Self>> {
        fn find(
            dir: &Dir,
            prefix: &str,
            paths: &mut Vec<String>,
            remaining: &mut usize,
            depth: usize,
        ) -> Result<()> {
            if depth > 64 {
                return Err(Error::new("size_limit"));
            }
            for entry in dir.entries().map_err(|_| Error::new("storage"))? {
                *remaining = remaining.checked_sub(1).ok_or(Error::new("size_limit"))?;
                let entry = entry.map_err(|_| Error::new("storage"))?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| Error::new("invalid_skill"))?;
                if !safe_relative(&name) || name.contains('/') {
                    return Err(Error::new("invalid_skill"));
                }
                let kind = entry.file_type().map_err(|_| Error::new("storage"))?;
                if kind.is_dir() {
                    let path = if prefix.is_empty() {
                        name.clone()
                    } else {
                        format!("{prefix}/{name}")
                    };
                    let child = dir
                        .open_dir_nofollow(&name)
                        .map_err(|_| Error::new("storage"))?;
                    find(&child, &path, paths, remaining, depth + 1)?;
                } else if kind.is_file() {
                    if name == "SKILL.md" && !prefix.is_empty() {
                        paths.push(prefix.to_owned());
                    }
                } else {
                    return Err(Error::new("invalid_skill"));
                }
            }
            Ok(())
        }
        let dir =
            Dir::open_ambient_dir(root, ambient_authority()).map_err(|_| Error::new("storage"))?;
        let mut paths = Vec::new();
        let mut remaining = max_entries;
        find(&dir, "", &mut paths, &mut remaining, 0)?;
        paths.sort_unstable();
        paths
            .into_iter()
            .map(|path| Self::load(root, &path))
            .collect()
    }
}

fn collect(
    dir: &Dir,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
    total: &mut usize,
    visited: &mut usize,
    depth: usize,
) -> Result<()> {
    if depth > 64 {
        return Err(Error::new("size_limit"));
    }
    for entry in dir.entries().map_err(|_| Error::new("storage"))? {
        *visited += 1;
        if *visited > MAX_SKILL_FILES * 4 {
            return Err(Error::new("size_limit"));
        }
        let entry = entry.map_err(|_| Error::new("storage"))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::new("invalid_skill"))?;
        if !safe_relative(&name) || name.contains('/') {
            return Err(Error::new("invalid_skill"));
        }
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry.file_type().map_err(|_| Error::new("storage"))?;
        if kind.is_dir() {
            let child = dir
                .open_dir_nofollow(&name)
                .map_err(|_| Error::new("storage"))?;
            collect(&child, &path, files, total, visited, depth + 1)?;
        } else if kind.is_file() {
            if files.len() >= MAX_SKILL_FILES {
                return Err(Error::new("size_limit"));
            }
            let mut options = OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No).nonblock(true);
            let file = dir
                .open_with(&name, &options)
                .map_err(|_| Error::new("storage"))?;
            if !file
                .metadata()
                .map_err(|_| Error::new("storage"))?
                .is_file()
            {
                return Err(Error::new("invalid_skill"));
            }
            let mut bytes = Vec::new();
            file.take((MAX_SKILL_BYTES - *total + 1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|_| Error::new("storage"))?;
            *total += bytes.len();
            if *total > MAX_SKILL_BYTES {
                return Err(Error::new("size_limit"));
            }
            files.insert(path, bytes);
        } else {
            return Err(Error::new("invalid_skill"));
        }
    }
    Ok(())
}

impl SkillProvider for DirectoryProvider {
    fn skill(&self) -> &Skill {
        self.0.skill()
    }
    fn read(&self, principal: &str, uri: &str) -> Result<Option<Vec<u8>>> {
        self.0.read(principal, uri)
    }
    fn resources(&self) -> Vec<Resource> {
        self.0.resources()
    }
}

type Generator = dyn Fn(&str, &str) -> Result<Option<Vec<u8>>> + Send + Sync;

/// A generated skill with an explicit dynamic marker and bounded reads.
/// It can never confer content-bound approval.
pub struct DynamicProvider {
    skill: Skill,
    resources: Vec<Resource>,
    generate: Box<Generator>,
    max_bytes: usize,
}

impl DynamicProvider {
    /// Construct a dynamic provider. The callback is invoked only for
    /// registered resource URIs beneath this skill and may use the principal.
    ///
    /// # Errors
    /// Rejects invalid metadata or out-of-scope resource descriptors.
    pub fn new(
        uri: SkillUri,
        frontmatter: SkillFrontmatter,
        mut resources: Vec<Resource>,
        max_bytes: usize,
        generate: impl Fn(&str, &str) -> Result<Option<Vec<u8>>> + Send + Sync + 'static,
    ) -> Result<Self> {
        let skill = Skill::new(uri.into_string(), frontmatter, SkillResources::Dynamic);
        validate_manifest(&skill)?;
        if !resources.iter().any(|res| res.uri == skill.uri) {
            resources.push(Resource::new(&skill.uri, "SKILL.md").with_mime_type("text/markdown"));
        }
        resources.sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
        if resources.len() > MAX_SKILL_FILES
            || resources.windows(2).any(|pair| pair[0].uri == pair[1].uri)
            || resources
                .iter()
                .any(|res| !within(root(&skill.uri), &res.uri))
        {
            return Err(Error::new("invalid_skill"));
        }
        Ok(Self {
            skill,
            resources,
            generate: Box::new(generate),
            max_bytes: max_bytes.min(MAX_SKILL_BYTES),
        })
    }
}

impl SkillProvider for DynamicProvider {
    fn skill(&self) -> &Skill {
        &self.skill
    }
    fn read(&self, principal: &str, uri: &str) -> Result<Option<Vec<u8>>> {
        if !self
            .resources
            .iter()
            .any(|resource| resource.uri == uri && !resource.is_directory())
        {
            return Ok(None);
        }
        let bytes = (self.generate)(principal, uri)?;
        if bytes
            .as_ref()
            .is_some_and(|value| value.len() > self.max_bytes)
        {
            return Err(Error::new("size_limit"));
        }
        Ok(bytes)
    }
    fn resources(&self) -> Vec<Resource> {
        self.resources.clone()
    }
}
