//! SEP-2640 Skills: snapshot providers, tenant views and content-bound approval.
//!
//! Providers are independent of the SDK transport. Delegate the corresponding
//! SDK server handler methods to a [Catalog]. A principal must come from the
//! application's authenticated authorization context, not from MCP metadata.

mod catalog;
mod manifest;
mod providers;

pub use catalog::{Access, Catalog, CatalogEntry, CatalogView, directory_children};
pub use manifest::{
    MAX_SKILL_BYTES, MAX_SKILL_FILES, approval_matches, manifest, parse_frontmatter,
    validate_manifest, verify_file,
};
pub use providers::{DirectoryProvider, DynamicProvider, EmbeddedProvider, SkillProvider};
pub use rmcp::model::{
    SKILLS_EXTENSION_ID, Skill, SkillFrontmatter, SkillResource, SkillResources,
};
