//! Independent routing, overflow and cache bounds.

use blitz_protocol::{ResourceUri, to_json};
use blitz_resources::{
    CacheHint, CacheScope, MemoryOverflowStore, OverflowPolicy, OverflowStore, ResourceGuard,
    ResourceRouter, ResourceTemplate, expand_template,
};
use rmcp::model::{CallToolResult, ContentBlock, ResourceContents};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[test]
fn template_binding_and_guard_precede_reader() {
    let guard = ResourceGuard::new(ResourceUri::new("mem://samples/reports").unwrap(), 64).unwrap();
    let mut router = ResourceRouter::new(guard);
    let invoked = Arc::new(AtomicBool::new(false));
    let read = Arc::clone(&invoked);
    let hint = CacheHint::new(10, CacheScope::Public);
    router
        .add_template(
            ResourceTemplate::new("mem://samples/reports/{name}", "Sample"),
            |_, _| {
                Ok(Some(BTreeMap::from([(
                    "name".into(),
                    json!("sample notes"),
                )])))
            },
            move |bindings, _, _| {
                read.store(true, Ordering::SeqCst);
                let uri = expand_template("mem://samples/reports/{name}", bindings)?;
                Ok((ResourceContents::text("Sample.", uri.into_string()), hint))
            },
        )
        .unwrap();
    assert!(
        router
            .read(
                &ResourceUri::new("mem://samples/reports/%2e%2e/secret").unwrap(),
                "tenant-a"
            )
            .is_err()
    );
    assert!(
        router
            .read(
                &ResourceUri::new("mem://samples/reports/other").unwrap(),
                "tenant-a"
            )
            .is_err()
    );
    assert!(!invoked.load(Ordering::SeqCst));
    let result = router
        .read(
            &ResourceUri::new("mem://samples/reports/sample%20notes").unwrap(),
            "tenant-a",
        )
        .unwrap();
    assert!(invoked.load(Ordering::SeqCst));
    assert_eq!(result.cache_scope, Some(CacheScope::Private));
    assert_eq!(to_json(&result.contents[0]).unwrap()["text"], "Sample.");
}

#[test]
fn overflow_store_expiry_and_context_isolation() {
    let policy = OverflowPolicy::new(1, CacheHint::new(100, CacheScope::Private));
    let result = CallToolResult::error(vec![ContentBlock::text("Synthetic output.")]);
    let store =
        MemoryOverflowStore::new(ResourceUri::new("mem://overflow").unwrap(), 1, 4096).unwrap();
    let overflow = policy
        .apply(result.clone(), &store, "tenant-a", 1000)
        .unwrap();
    assert_eq!(overflow.is_error, Some(true));
    let uri = ResourceUri::new(&overflow.content[0].as_resource_link().unwrap().uri).unwrap();
    assert!(store.read(&uri, "tenant-b", 1001).is_err());
    assert_eq!(store.read(&uri, "tenant-a", 1050).unwrap().ttl_ms, Some(50));
    assert!(
        policy
            .apply(result.clone(), &store, "tenant-a", 1050)
            .is_err()
    );
    assert!(store.read(&uri, "tenant-a", 1100).is_err());
    assert!(policy.apply(result, &store, "tenant-a", 1100).is_ok());
}

#[test]
fn rfc6570_composite_and_prefix_expansion() {
    let bindings = BTreeMap::from([
        ("list".into(), json!(["one", "two"])),
        ("text".into(), json!("école")),
    ]);
    let uri = expand_template("mem://samples/{text:1}{?list*}", &bindings).unwrap();
    assert_eq!(uri.as_str(), "mem://samples/%C3%A9?list=one&list=two");
}
