//! Stable protocol facade is usable without optional modules.

use blitz_mcp::protocol::{
    self, ContinuationToken, ResourceUri, Sha256Digest, SkillUri, SubscriptionId, TaskId,
    canonical_json, parse_json, rmcp,
};
use serde_json::json;

#[test]
fn core_identifiers_and_encoding() {
    assert!(ResourceUri::new("not-a-uri").is_err());
    assert!(SkillUri::new("skill://sample/%2e%2e/SKILL.md").is_err());
    assert!(Sha256Digest::new("sha256:BAD").is_err());
    assert!(TaskId::new("").is_err());
    assert!(ContinuationToken::new("bad\nstate").is_err());
    assert!(SubscriptionId::new(rmcp::model::RequestId::Number(i64::MAX)).is_err());
    assert!(serde_json::from_value::<SkillUri>(json!("skill://sample/file.txt")).is_err());
    assert_eq!(
        serde_json::to_value(SkillUri::new("skill://sample/SKILL.md").unwrap()).unwrap(),
        "skill://sample/SKILL.md"
    );
    let parsed = parse_json(r#"{"b":1,"a":{"z":"é","b":null}}"#.as_bytes(), 128).unwrap();
    assert_eq!(
        String::from_utf8(canonical_json(&parsed).unwrap()).unwrap(),
        r#"{"a":{"b":null,"z":"é"},"b":1}"#
    );
    assert!(parse_json(br#"{"a":1,"a":2}"#, 128).is_err());
    assert!(canonical_json(&json!(1.25)).is_err());
    assert!(canonical_json(&json!({"é":1})).is_err());
    assert!(canonical_json(&json!(9_007_199_254_740_992u64)).is_err());
}

#[test]
fn stable_profile_never_accepts_preview() {
    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2027-03-30",
        "io.modelcontextprotocol/clientCapabilities":{}});
    assert!(protocol::profile::check("core", "RequestMetaObject", &meta).is_err());
    assert!(
        protocol::profile::validate(
            "experimental/2027-03-30/core.schema.json#/$defs/RequestMetaObject",
            &meta
        )
        .is_err()
    );
    let meta = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":{"extensions":{"io.modelcontextprotocol/files":{}}}});
    assert!(protocol::profile::check("core", "RequestMetaObject", &meta).is_err());
}

#[cfg(feature = "experimental-2027-03-30")]
#[test]
fn preview_is_separate_and_explicit() {
    use blitz_mcp::experimental::{EVENTS, FILES, Negotiation};
    let proposed = [FILES.to_owned(), EVENTS.to_owned()];
    let peer = [EVENTS.to_owned()];
    let disabled = Negotiation::select(false, &proposed, &peer);
    assert_eq!(disabled.protocol_version(), protocol::VERSION);
    assert_eq!(disabled.extensions().len(), 0);
    let enabled = Negotiation::select(true, &proposed, &peer);
    assert_eq!(enabled.extensions(), &[EVENTS]);
    let meta = enabled
        .metadata(
            rmcp::model::Implementation::new("sample", "1"),
            rmcp::model::ClientCapabilities::default(),
        )
        .unwrap();
    assert!(protocol::require_stable_meta(&meta).is_err());
}
