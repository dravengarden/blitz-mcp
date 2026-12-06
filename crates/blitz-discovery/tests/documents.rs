//! Validated public discovery document emission and generated schemas.

use blitz_discovery::{
    AiCatalog, RegistryServer, ServerCard, ToolCatalog, ai_catalog_url, application_schema,
    server_card_url,
};
use rmcp::model::Tool;
use schemars::JsonSchema;
use serde_json::json;

#[derive(JsonSchema)]
struct Arguments {
    /// Synthetic identifier.
    id: String,
}

#[test]
fn schemars_and_schema_budget() {
    let arg = Arguments {
        id: "sample".into(),
    };
    assert_eq!(arg.id, "sample");
    let schema = application_schema::<Arguments>().unwrap();
    let mut tool = Tool::default();
    tool.name = "lookup".into();
    tool.input_schema = schema;
    let catalog = ToolCatalog::new(vec![tool.clone()], 4096).unwrap();
    assert!(catalog.schema_bytes() > 0);
    assert!(ToolCatalog::new(vec![tool.clone()], catalog.schema_bytes() - 1).is_err());
    assert!(ToolCatalog::new(vec![tool.clone(), tool], 4096).is_err());
}

#[test]
fn discovery_documents_use_modern_remotes() {
    let url = "https://server.example.test/mcp";
    let card = ServerCard::remote("example.test/sample", "2.0.0", "Sample server.", url).unwrap();
    let catalog = AiCatalog::entries(vec![json!({"identifier":"urn:air:example.test:mcp:sample","type":"application/mcp-server-card+json","data":card.as_json()})]).unwrap();
    assert_ne!(catalog.emit().unwrap().len(), 0);
    assert!(RegistryServer::remote("example.test/sample", "2.0.0", "Sample server.", url).is_ok());
    assert_eq!(
        server_card_url(url).unwrap().as_str(),
        "https://server.example.test/mcp/server-card"
    );
    assert_eq!(
        ai_catalog_url(url).unwrap().as_str(),
        "https://server.example.test/.well-known/ai-catalog.json"
    );
    assert!(ServerCard::remote("sample", "2.0.0", "Sample server.", url).is_err());
}
