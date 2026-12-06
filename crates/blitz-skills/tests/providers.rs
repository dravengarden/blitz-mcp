//! Directory, embedded and dynamic providers expose bytes through one policy.

use blitz_protocol::{ResourceUri, SkillUri, to_json};
use blitz_skills::{
    Access, Catalog, DirectoryProvider, DynamicProvider, EmbeddedProvider, SkillFrontmatter,
    SkillProvider, verify_file,
};
use rmcp::model::CacheScope;
use std::{collections::BTreeMap, fs};

const MAIN: &[u8] = b"---\r\nname: sample\r\ndescription: Synthetic skill.\r\n---\r\n";
const URI: &str = "skill://sample/SKILL.md";

#[test]
fn directory_snapshots_cover_nested_and_binary_files() {
    let root = tempfile::tempdir().unwrap();
    let skill = root.path().join("sample");
    let child = skill.join("nested");
    fs::create_dir_all(&child).unwrap();
    fs::write(skill.join("SKILL.md"), MAIN).unwrap();
    fs::write(skill.join(".hidden"), b"covered").unwrap();
    fs::write(
        child.join("SKILL.md"),
        b"---\nname: nested\ndescription: Nested sample.\n---\n",
    )
    .unwrap();
    fs::write(child.join("raw.bin"), [0, 255, 1]).unwrap();
    let providers = DirectoryProvider::collection(root.path(), 16).unwrap();
    assert_eq!(providers.len(), 2);
    let entrypoint = providers[0].skill().clone();
    assert_eq!(entrypoint.uri, URI);
    let mut catalog = Catalog::new(2000, false, true);
    for provider in providers {
        catalog.add(provider, Access::Public).unwrap();
    }
    fs::write(skill.join("SKILL.md"), b"new content").unwrap();
    let read = catalog
        .read("tenant-a", &ResourceUri::new(URI).unwrap())
        .unwrap();
    assert_eq!(
        verify_file(&entrypoint, URI, &to_json(&read.contents[0]).unwrap()).unwrap(),
        MAIN
    );
    let raw = "skill://sample/nested/raw.bin";
    let read = catalog
        .read("tenant-a", &ResourceUri::new(raw).unwrap())
        .unwrap();
    assert_eq!(
        verify_file(&entrypoint, raw, &to_json(&read.contents[0]).unwrap()).unwrap(),
        [0, 255, 1]
    );
    assert_eq!(
        catalog
            .directory("tenant-a", &ResourceUri::new("skill://sample").unwrap())
            .unwrap()
            .resources
            .len(),
        3
    );
}

#[cfg(unix)]
#[test]
fn directory_symlink_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let skill = root.path().join("sample");
    fs::create_dir(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), MAIN).unwrap();
    fs::write(root.path().join("outside.txt"), b"synthetic").unwrap();
    std::os::unix::fs::symlink(root.path().join("outside.txt"), skill.join("link.txt")).unwrap();
    assert!(DirectoryProvider::load(root.path(), "sample").is_err());
}

#[test]
fn private_and_dynamic_policy() {
    let mut catalog = Catalog::new(1000, false, true);
    let private = Access::Principals(["tenant-a".into()].into_iter().collect());
    let provider = DynamicProvider::new(
        SkillUri::new(URI).unwrap(),
        SkillFrontmatter::new("sample", "Generated sample."),
        Vec::new(),
        64,
        |principal, _| Ok(Some(principal.as_bytes().to_vec())),
    )
    .unwrap();
    catalog.add(provider, private).unwrap();
    assert_eq!(
        catalog.list("tenant-b").unwrap().cache_scope,
        Some(CacheScope::Private)
    );
    assert_eq!(catalog.list("tenant-b").unwrap().skills.len(), 0);
    assert!(
        catalog
            .read("tenant-b", &ResourceUri::new(URI).unwrap())
            .is_err()
    );
    let result = catalog
        .read("tenant-a", &ResourceUri::new(URI).unwrap())
        .unwrap();
    assert_eq!(result.cache_scope, Some(CacheScope::Private));
    assert_eq!(result.ttl_ms, Some(0));
    let child = EmbeddedProvider::new(
        "sample/nested",
        BTreeMap::from([(
            "SKILL.md".into(),
            b"---\nname: nested\ndescription: Nested.\n---\n".to_vec(),
        )]),
    )
    .unwrap();
    assert!(catalog.add(child, Access::Public).is_err());
}
