//! Functions defined by Rust types, and programs that attack the parser.

use blitz_codeact::{CodeActError, FailureFields, Language, Namespace, ReadMethod, Registry};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::{Duration, Instant};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Order {
    Newest,
    Oldest,
}

#[derive(Deserialize, JsonSchema)]
struct Search {
    /// Words to find
    query: String,
    #[serde(default)]
    #[schemars(range(min = 1.0, max = 100.0))]
    limit: u32,
    order: Option<Order>,
}

#[derive(Serialize, JsonSchema)]
struct Found {
    items: Vec<Item>,
}

#[derive(Serialize, JsonSchema)]
struct Item {
    title: String,
    score: Option<f64>,
}

const EXAMPLE: &str = r#"return await sdk.notes.search({ query: "a" })"#;

fn registry() -> Registry<&'static str> {
    let search = ReadMethod::new(
        "Search sample notes",
        EXAMPLE,
        |input: Search, user: &'static str| async move {
            match input.query.as_str() {
                "io" => Err(std::io::Error::other("secret path"))?,
                "limit" => Err(CodeActError::new("rate_limited", "Slow down").with(
                    FailureFields {
                        hint: Some("Retry later.".into()),
                        ..Default::default()
                    },
                )),
                _ => {
                    let order = match input.order {
                        Some(Order::Newest) => "newest",
                        Some(Order::Oldest) => "oldest",
                        None => "any",
                    };
                    Ok(Found {
                        items: vec![Item {
                            title: format!("{user} {} {order}", input.limit),
                            score: None,
                        }],
                    })
                }
            }
        },
    );
    let notes = Namespace::new("Sample notes").method("search", search.unwrap());
    Registry::new("sdk", [("notes", notes)]).unwrap()
}

#[test]
fn rust_types_become_compact_typescript() {
    let registry = registry();
    let (symbol, signature) = registry.signatures().next().unwrap();
    assert_eq!(symbol, "sdk.notes.search");
    assert_eq!(
        signature,
        "sdk.notes.search(input: { query: string /* Words to find */; \
         limit?: number /* int, 1..100, default 0 */; order?: \"newest\" | \"oldest\" | null }): \
         Promise<{ items: ({ score: number | null; title: string })[] }>"
    );
}

#[tokio::test]
async fn handlers_get_checked_input_and_do_not_leak_errors() {
    let registry = registry();
    let call = async |args| registry.invoke("sdk.notes.search", args, "sample").await;
    assert_eq!(
        call(json!({"query": "a", "limit": 2, "order": "newest"})).await,
        Ok(json!({"items": [{"title": "sample 2 newest", "score": null}]}))
    );
    let typo = call(json!({"query": "a", "limt": 2})).await.unwrap_err();
    assert_eq!(typo.hint.as_deref(), Some("Did you mean `limit`?"));
    let hidden = call(json!({"query": "a", "limit": "private value"})).await;
    assert!(!hidden.unwrap_err().message.contains("private value"));
    let internal = call(json!({"query": "io"})).await.unwrap_err();
    assert_eq!(internal.code, "handler_error");
    assert_eq!(internal.message, "The SDK function failed");
    let limited = call(json!({"query": "limit"})).await.unwrap_err();
    assert_eq!(limited.code, "rate_limited");
    assert_eq!(limited.hint.as_deref(), Some("Retry later."));
    assert_eq!(limited.symbol.as_deref(), Some("sdk.notes.search"));
}

#[test]
fn hostile_programs_end_quickly_without_exhausting_the_stack() {
    let registry = registry();
    let repeated = |text: &str| text.repeat(60_000 / text.len());
    let programs = [
        format!("return {}", repeated("(")),
        format!("return {}", repeated("a<")),
        format!("return {}", repeated("<a>")),
        format!("return {}", "<a>(".repeat(200)),
        format!("return {}", "new a<(a=".repeat(100)),
        // The division hides the rest of the line from the bracket count.
        format!("return a++ / ({}", repeated("<a>(")),
        format!("return a++ / ({}", repeated("(")),
        format!("return {}1", repeated("!")),
        format!("return {}1", repeated("a=>")),
        format!("return {}1", repeated("1+")),
        repeated("if(a);else "),
    ];
    let started = Instant::now();
    for program in &programs {
        for language in [Language::Ts, Language::Js] {
            // Whether it is accepted does not matter here.
            let _ = registry.prepare(program, language);
        }
    }
    assert!(started.elapsed() < Duration::from_secs(60));
    assert_eq!(
        registry.prepare("return 1", Language::Js).unwrap(),
        "return 1"
    );
    let long = registry.prepare(&" ".repeat(70_000), Language::Js);
    assert_eq!(long.unwrap_err().code, "invalid_request");
}

#[test]
fn erased_types_keep_positions() {
    let source = registry().prepare("const a: number = 1;\nreturn a;", Language::Ts);
    assert_eq!(source.unwrap(), "const a         = 1;\nreturn a;");
}

#[test]
fn remote_schema_references_are_not_fetched() {
    let remote = json!({"type": "object", "$ref": "https://example.test/schema.json"});
    let method = ReadMethod::<()>::from_schemas("Sample", EXAMPLE, remote, json!({}), |_, ()| {
        Box::pin(async { Ok(json!(null)) })
    });
    assert!(method.is_err());
}
