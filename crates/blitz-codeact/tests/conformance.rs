//! The shared vectors, executed against the Rust implementation.

use blitz_codeact::{
    CodeActError, CodeActFailure, FailureFields, Language, Namespace, ReadMethod, Registry,
};
use blitz_protocol::{Sha256Digest, canonical_json, from_json, parse_json};
use serde_json::{Value, json};
use std::path::PathBuf;

fn load(path: &str) -> Value {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    parse_json(&std::fs::read(root.join(path)).unwrap(), 4 * 1024 * 1024).unwrap()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap()
}

fn registry(definition: &Value) -> blitz_protocol::Result<Registry<()>> {
    let mut namespaces = Vec::new();
    for (name, namespace) in definition["namespaces"].as_object().unwrap() {
        let mut built = Namespace::new(text(namespace, "description"));
        for (name, method) in namespace["methods"].as_object().unwrap() {
            let method = ReadMethod::from_schemas(
                text(method, "summary"),
                text(method, "example"),
                method["input"].clone(),
                method["output"].clone(),
                |_, ()| Box::pin(async { Err(CodeActError::new("reached", "Sample")) }),
            )?;
            built = built.method(name, method);
        }
        namespaces.push((name.clone(), built));
    }
    Registry::new(text(definition, "root"), namespaces)
}

/// Wording that comes from a parser or schema validator is not part of the contract.
fn refusal(failure: &CodeActFailure) -> Value {
    let external = matches!(failure.code.as_str(), "syntax_error" | "unsupported_syntax")
        || (failure.code == "invalid_argument" && failure.message != "Unrecognized input field");
    let mut error = json!(failure);
    if external {
        assert_ne!(failure.message, "");
        error.as_object_mut().unwrap().remove("message");
    }
    json!({"ok": false, "error": error})
}

async fn evaluate(operation: &str, input: &Value, definition: &Value) -> Value {
    if operation == "codeact.failure" {
        let fields: FailureFields = from_json(input["fields"].clone()).unwrap();
        return json!(CodeActFailure::new(
            text(input, "code"),
            text(input, "message"),
            fields
        ));
    }
    let registry = registry(definition);
    if operation == "codeact.catalog" {
        return registry.map_or_else(
            |_| json!({"ok": false, "reason": "invalid_registry"}),
            |registry| {
                let signatures: Vec<&str> = registry.signatures().map(|(_, text)| text).collect();
                json!({
                    "ok": true,
                    "digest": registry.catalog_digest().as_str(),
                    "index": registry.index(),
                    "bindings": registry.bindings(),
                    "signatures": signatures,
                })
            },
        );
    }
    let registry = registry.unwrap();
    let done = |failure: Option<Box<CodeActFailure>>| {
        failure.map_or_else(|| json!({"ok": true}), |failure| refusal(&failure))
    };
    match operation {
        "codeact.help" => match registry.help(input["query"].as_str()) {
            Ok(document) => {
                let mut value = json!(document);
                value["ok"] = json!(true);
                value
            }
            Err(failure) => refusal(&failure),
        },
        "codeact.symbol" => json!(registry.unknown_symbol(text(input, "symbol"))),
        "codeact.arguments" => done(
            registry
                .invoke(text(input, "symbol"), input["args"].clone(), ())
                .await
                .err()
                .filter(|failure| failure.code != "reached"),
        ),
        "codeact.program" => {
            let language: Language = from_json(input["language"].clone()).unwrap();
            done(registry.prepare(text(input, "code"), language).err())
        }
        other => panic!("unhandled operation {other}"),
    }
}

#[tokio::test]
async fn shared_vectors() {
    let suite = load("codeact/vectors.json");
    assert_eq!(
        load("digests.json")["files"]["codeact/vectors.json"],
        Sha256Digest::of(&canonical_json(&suite).unwrap()).as_str()
    );
    let cases = suite["vectors"].as_array().unwrap();
    let mut failed = Vec::new();
    for case in cases {
        let input = &case["input"];
        // A string names the case that defines the registry.
        let definition = match input["registry"].as_str() {
            Some(id) => &cases.iter().find(|case| case["id"] == id).unwrap()["input"]["registry"],
            None => &input["registry"],
        };
        let actual = evaluate(text(case, "operation"), input, definition).await;
        if actual != case["expected"] {
            failed.push(format!(
                "{}\n  actual   {actual}\n  expected {}",
                case["id"], case["expected"]
            ));
        }
    }
    assert_ne!(cases.len(), 0);
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
