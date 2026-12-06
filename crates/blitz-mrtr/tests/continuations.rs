//! Actual cryptographic continuation signing and response validation.

use blitz_mrtr::{
    ContinuationClaims, ContinuationCodec, ContinuationState, RequestBinding, continue_tool,
    form_request, input_required,
};
use blitz_protocol::ContinuationToken;
use rmcp::model::CallToolRequestParams;
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn signed_state_is_bound_and_tamper_evident() {
    let codec = ContinuationCodec::new(vec![2; 32], 100).unwrap();
    let binding = RequestBinding {
        principal: "tenant-a",
        method: "tools/call",
        name: "lookup",
    };
    let state = ContinuationState {
        claims: ContinuationClaims {
            principal: binding.principal.into(),
            method: binding.method.into(),
            name: binding.name.into(),
            issued_at_ms: 100,
            expires_at_ms: 200,
        },
        state: json!({"choice":"sample"}),
    };
    let token = codec.seal(&state).unwrap();
    assert_eq!(codec.open(&token, binding, 199).unwrap().state, state.state);
    assert!(codec.open(&token, binding, 200).is_err());
    assert!(codec.open(&token, binding, 99).is_err());
    assert!(
        codec
            .open(
                &token,
                RequestBinding {
                    principal: "tenant-b",
                    ..binding
                },
                150
            )
            .is_err()
    );
    assert!(
        codec
            .open(
                &token,
                RequestBinding {
                    name: "summarize",
                    ..binding
                },
                150
            )
            .is_err()
    );
    let wrong = ContinuationCodec::new(vec![3; 32], 100).unwrap();
    assert!(wrong.open(&token, binding, 150).is_err());
    let mut tampered = token.into_string();
    let position = tampered.rfind('.').unwrap() + 1;
    let original = tampered.as_bytes()[position];
    tampered.replace_range(
        position..=position,
        if original == b'A' { "B" } else { "A" },
    );
    assert!(
        codec
            .open(&ContinuationToken::new(tampered).unwrap(), binding, 150)
            .is_err()
    );
}

#[test]
fn continuation_preserves_original_arguments_and_requires_matching_form() {
    let requests = BTreeMap::from([(
        "choice".into(),
        form_request(
            "Sample form",
            json!({"type":"object","properties":{"title":{"type":"string"}},"required":["title"]}),
        )
        .unwrap(),
    )]);
    let token = ContinuationToken::new("opaque-sample").unwrap();
    let required = input_required(requests, &token).unwrap();
    let mut original = CallToolRequestParams::new("lookup");
    original.arguments = Some(serde_json::from_value(json!({"id":"sample"})).unwrap());
    let responses = BTreeMap::from([(
        "choice".into(),
        json!({"action":"accept","content":{"title":"Sample"}}),
    )]);
    let resumed = continue_tool(&original, &required, responses).unwrap();
    assert_eq!(resumed.name, original.name);
    assert_eq!(resumed.arguments, original.arguments);
    assert_eq!(resumed.request_state.as_deref(), Some(token.as_str()));
    assert!(continue_tool(&original, &required, BTreeMap::new()).is_err());
    assert!(
        continue_tool(
            &original,
            &required,
            BTreeMap::from([(
                "choice".into(),
                json!({"action":"accept","content":{"title":7}})
            )])
        )
        .is_err()
    );
}
