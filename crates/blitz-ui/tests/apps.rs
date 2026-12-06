//! Construct a UI resource with a restrictive CSP and compact model result.

use blitz_protocol::{ResourceUri, from_json};
use blitz_ui::{AppResource, Csp, Visibility, model_summary};
use serde_json::json;

#[test]
fn html_never_needs_to_enter_the_model_track() {
    let uri = ResourceUri::new("ui://samples/report.html").unwrap();
    assert!(
        AppResource::new(
            uri.clone(),
            "Sample",
            "<p>Sample</p>",
            &Csp {
                connect_domains: vec!["https://*.example.test".into()],
                ..Csp::default()
            },
            1024
        )
        .is_err()
    );
    let app = AppResource::new(uri, "Sample", "<p>Sample</p>", &Csp::default(), 1024).unwrap();
    let tool = app
        .link_tool(
            from_json(json!({"name":"show","inputSchema":{"type":"object"}})).unwrap(),
            &[Visibility::Model, Visibility::App],
        )
        .unwrap();
    assert!(model_summary(&tool, &app, "One record.", json!({"count":1}), 64).is_ok());
    assert!(model_summary(&tool, &app, "<p>Sample</p>", json!({"count":1}), 64).is_err());
    assert!(model_summary(&tool, &app, "One record.", json!({"count":1}), 1).is_err());
}
