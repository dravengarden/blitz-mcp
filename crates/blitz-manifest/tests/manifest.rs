use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("../../../examples/commerce/manifest.json");

fn example() -> Value {
    serde_json::from_str(EXAMPLE).unwrap()
}

fn codes(v: &Value) -> Vec<&'static str> {
    match blitz_manifest::parse(v.to_string().as_bytes()) {
        Ok(_) => Vec::new(),
        Err(problems) => problems.into_iter().map(|p| p.code).collect(),
    }
}

fn with_op(op: Value) -> Value {
    let mut m = example();
    m["operations"].as_array_mut().unwrap().push(op);
    m
}

fn read_op(name: &str, input: Value, numeric: Value) -> Value {
    json!({
        "name": name, "kind": "read", "summary": "x",
        "input": input, "output": {"type": "object"}, "numeric": numeric,
        "scope": {"resource": "r"},
        "budgets": {"max_rows": 1, "max_bytes": 1, "timeout_ms": 1}
    })
}

#[test]
fn example_is_valid_and_generated_files_are_current() {
    let m = blitz_manifest::parse(EXAMPLE.as_bytes()).expect("valid example");
    assert_eq!(
        blitz_manifest::declarations(&m),
        include_str!("../../../examples/commerce/api.d.ts")
    );
    assert_eq!(
        format!("{:#}\n", blitz_manifest::help(&m)),
        include_str!("../../../examples/commerce/help.json")
    );
}

#[test]
fn revision_ignores_key_order_and_whitespace() {
    let a = blitz_manifest::parse(EXAMPLE.as_bytes()).unwrap().revision;
    let compact = serde_json::to_vec(&example()).unwrap();
    assert_eq!(blitz_manifest::parse(&compact).unwrap().revision, a);
}

#[test]
fn actions_are_describe_only() {
    let m = blitz_manifest::parse(EXAMPLE.as_bytes()).unwrap();
    assert!(!blitz_manifest::declarations(&m).contains("note"));
    let help = blitz_manifest::help(&m);
    assert_eq!(
        help["topics"]["tickets"]["actions"][0]["name"],
        "tickets.note"
    );
}

#[test]
fn help_index_disambiguates_reserved_topics_and_strips_comment_breaks() {
    let mut op = read_op("index.search", json!({"type": "object"}), json!({}));
    op["summary"] = json!("Find keys. */\n第二行\u{2028}Last line.");
    let mut raw = with_op(op);
    raw["operations"].as_array_mut().unwrap().push(read_op(
        "index.lookup",
        json!({"type": "object"}),
        json!({}),
    ));
    let manifest = blitz_manifest::parse(&serde_json::to_vec(&raw).unwrap()).unwrap();
    let help = blitz_manifest::help(&manifest);
    let index = help["index"].as_array().unwrap();
    let entry = index
        .iter()
        .find(|entry| entry["topic"] == "index")
        .unwrap();
    assert_eq!(entry["help"], "index.lookup");
    assert_eq!(entry["summary"], "lookup, search");
    assert!(
        help["topics"]["index"]["declarations"]
            .as_str()
            .unwrap()
            .contains("/** Find keys. * / 第二行 Last line. */")
    );
}

#[test]
fn number_fields_need_a_matching_grammar() {
    let input = json!({"type": "object", "properties": {"n": {"type": "integer"}}});
    assert!(
        codes(&with_op(read_op("x.a", input.clone(), json!({}))))
            .contains(&"numeric_grammar_missing")
    );
    assert!(
        codes(&with_op(read_op(
            "x.a",
            input,
            json!({"/input/n": "id_string"})
        )))
        .contains(&"numeric_grammar_mismatch")
    );
    let stale = read_op(
        "x.a",
        json!({"type": "object"}),
        json!({"/input/gone": "int53"}),
    );
    assert!(codes(&with_op(stale)).contains(&"numeric_unknown_pointer"));
    let float = read_op(
        "x.a",
        json!({"type": "object", "properties": {"n": {"type": "number"}}}),
        json!({"/input/n": "int53"}),
    );
    assert!(codes(&with_op(float)).contains(&"non_integer_number_type"));
}

#[test]
fn non_integer_numbers_and_unsupported_keywords_are_rejected() {
    let op = read_op(
        "x.a",
        json!({"type": "object", "properties": {"s": {"type": "string", "maxLength": 1.5}}}),
        json!({}),
    );
    assert!(codes(&with_op(op)).contains(&"non_integer_number"));
    let op = read_op(
        "x.a",
        json!({"type": "object", "properties": {"s": {"$ref": "#/x"}}}),
        json!({}),
    );
    assert!(codes(&with_op(op)).contains(&"unsupported_schema_keyword"));
}

#[test]
fn names_must_be_valid_unique_and_not_reserved() {
    assert!(
        codes(&with_op(read_op(
            "orders.delete",
            json!({"type": "object"}),
            json!({})
        )))
        .contains(&"invalid_name")
    );
    assert!(
        codes(&with_op(read_op(
            "orders.get",
            json!({"type": "object"}),
            json!({})
        )))
        .contains(&"duplicate_name")
    );
    assert!(
        codes(&with_op(read_op(
            "orders.get.more",
            json!({"type": "object"}),
            json!({})
        )))
        .contains(&"namespace_collides_with_operation")
    );
    assert!(
        codes(&with_op(read_op(
            "single",
            json!({"type": "object"}),
            json!({})
        )))
        .contains(&"invalid_name")
    );
}

#[test]
fn action_and_direct_tool_contracts_are_enforced() {
    let mut op = read_op(
        "x.act",
        json!({"type": "object", "properties": {"id": {"type": "string"}}}),
        json!({}),
    );
    op["kind"] = json!("action");
    let mut full = op.clone();
    full["action"] = json!({
        "guarantee": "idempotent_by_scoped_id",
        "id_field": "/input/id",
        "domain": "calls",
        "staged": true,
        "requires_confirmation": false,
        "long_running": true,
        "external_effects": true
    });
    full["direct_tool"] = json!({
        "name": "x_act",
        "description": "Direct action shortcut",
        "destructive": true,
        "idempotent": true
    });
    assert_eq!(codes(&with_op(full.clone())), Vec::<&str>::new());

    let parsed = blitz_manifest::parse(with_op(full.clone()).to_string().as_bytes()).unwrap();
    // Read declarations never include actions (even staged ones).
    assert!(!blitz_manifest::declarations(&parsed).contains("function act("));
    // Write declarations include read operations plus staged actions, never unstaged actions.
    let write_dts = blitz_manifest::write_declarations(&parsed);
    assert!(write_dts.contains("function act("));
    assert!(!write_dts.contains("function note("));
    let sdk = blitz_manifest::sdk_document(&parsed);
    assert!(sdk.contains("[staged write]"));
    assert!(sdk.contains("domain=calls"));
    assert!(sdk.contains("long_running"));

    // Staged + requires_confirmation is explicitly rejected so staged programs cannot bypass confirmation.
    let mut staged_confirm = full.clone();
    staged_confirm["action"]["requires_confirmation"] = json!(true);
    assert!(codes(&with_op(staged_confirm)).contains(&"staged_requires_confirmation_unsupported"));

    // Non-staged confirmation-gated action is accepted and advertises requires_confirmation in SDK.
    let mut direct_confirm = full.clone();
    direct_confirm["action"]["staged"] = json!(false);
    direct_confirm["action"]["requires_confirmation"] = json!(true);
    let parsed_confirm =
        blitz_manifest::parse(with_op(direct_confirm).to_string().as_bytes()).unwrap();
    assert!(blitz_manifest::sdk_document(&parsed_confirm).contains("requires_confirmation"));

    let mut bad_domain = op.clone();
    bad_domain["action"] = json!({"guarantee": "none", "domain": "BAD DOMAIN"});
    assert!(codes(&with_op(bad_domain)).contains(&"invalid_domain"));

    let mut no_id = op.clone();
    no_id["action"] = json!({"guarantee": "idempotent_by_scoped_id"});
    assert!(codes(&with_op(no_id)).contains(&"missing"));

    let mut ok = op.clone();
    ok["action"] = json!({"guarantee": "idempotent_by_scoped_id", "id_field": "/input/id"});
    assert!(codes(&with_op(ok)).is_empty());

    let mut read_with_action = read_op("x.r", json!({"type": "object"}), json!({}));
    read_with_action["action"] = json!({"guarantee": "none"});
    assert!(codes(&with_op(read_with_action)).contains(&"action_on_read"));
    assert!(codes(&with_op(op)).contains(&"missing"));

    // Duplicate direct_tool names are rejected.
    let mut dup = with_op(full);
    let mut op2 = read_op("x.other", json!({"type": "object"}), json!({}));
    op2["direct_tool"] = json!({"name": "x_act"});
    dup["operations"].as_array_mut().unwrap().push(op2);
    assert!(codes(&dup).contains(&"duplicate_direct_tool"));
}

#[test]
fn grammars_behind_a_literal_star_property_are_rejected() {
    // A property literally named `*` produces the same pointer as array
    // items; a grammar there is ambiguous.
    let literal = read_op(
        "x.a",
        json!({"type": "object", "properties": {"m": {"type": "object",
            "properties": {"*": {"type": "string"}}}}}),
        json!({"/input/m/*": "decimal_string"}),
    );
    assert!(codes(&with_op(literal)).contains(&"ambiguous_literal_star"));
    // Also when the grammar sits deeper below the literal key.
    let nested = read_op(
        "x.a",
        json!({"type": "object", "properties": {"*": {"type": "object",
            "properties": {"n": {"type": "integer"}}}}}),
        json!({"/input/*/n": "int53"}),
    );
    assert!(codes(&with_op(nested)).contains(&"ambiguous_literal_star"));
    // Also when the literal `*` property is a boolean subschema (the
    // pointer is otherwise recorded through `items` of another variant).
    let boolean = read_op(
        "x.a",
        json!({"type": "object", "properties": {"m": {"anyOf": [
            {"type": "array", "items": {"type": "string"}},
            {"type": "object", "properties": {"*": true}}]}}}),
        json!({"/input/m/*": "decimal_string"}),
    );
    assert!(codes(&with_op(boolean)).contains(&"ambiguous_literal_star"));
    // The same pointer reached through `items` alone is fine, as is a
    // literal `*` key without a grammar.
    let items = read_op(
        "x.a",
        json!({"type": "object", "properties": {"m": {"type": "array",
            "items": {"type": "string"}}}}),
        json!({"/input/m/*": "decimal_string"}),
    );
    assert_eq!(codes(&with_op(items)), Vec::<&str>::new());
    let plain = read_op(
        "x.a",
        json!({"type": "object", "properties": {"*": {"type": "string"}}}),
        json!({}),
    );
    assert_eq!(codes(&with_op(plain)), Vec::<&str>::new());
    // Consumers can detect it on operations constructed directly.
    let m = blitz_manifest::parse(example().to_string().as_bytes()).unwrap();
    let mut op = m.operations[0].clone();
    op.input = json!({"type": "object", "properties": {"*": {"type": "string"}}});
    op.numeric = [("/input/*".to_owned(), blitz_manifest::Grammar::IdString)].into();
    assert_eq!(blitz_manifest::literal_star_pointers(&op), vec!["/input/*"]);
}
