//! Draft client path uses the SDK custom-request hook only after opt-in.

#![cfg(feature = "experimental-2027-03-30")]

use blitz_client::{ClientOptions, experimental::PreviewClient};
use blitz_protocol::{
    ResourceUri,
    experimental::{EVENTS, FILES, VERSION},
    from_json, to_json,
};
use rmcp::{
    ErrorData, ServerHandler,
    model::{
        CustomRequest, CustomResult, Implementation, ProtocolVersion, ServerCapabilities,
        ServerConfig,
    },
    service::{RequestContext, RoleServer, serve_directly},
};
use serde_json::json;
use std::borrow::Cow;

struct PreviewServer;

impl ServerHandler for PreviewServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities: ServerCapabilities =
            from_json(json!({"extensions":{EVENTS:{}}})).unwrap();
        ServerConfig::new(capabilities).with_protocol_version(from_json(json!(VERSION)).unwrap())
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Owned(vec![from_json(json!(VERSION)).unwrap()])
    }

    fn on_custom_request(
        &self,
        request: CustomRequest,
        context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<CustomResult, ErrorData>> {
        assert_eq!(request.method, "events/list");
        let meta = to_json(&context.meta).unwrap();
        assert_eq!(meta["io.modelcontextprotocol/protocolVersion"], VERSION);
        let extensions = &meta["io.modelcontextprotocol/clientCapabilities"]["extensions"];
        assert!(extensions.get(EVENTS).is_some());
        assert!(extensions.get(FILES).is_none());
        std::future::ready(Ok(CustomResult::new(
            json!({"resultType":"complete","events":[]}),
        )))
    }
}

#[tokio::test]
async fn preview_custom_request_is_negotiated_and_validated() {
    let (server_side, client_side) = tokio::io::duplex(64 * 1024);
    let server = serve_directly::<RoleServer, _, _, _, _>(PreviewServer, server_side, None);
    let client = PreviewClient::connect(
        client_side,
        ClientOptions::new(ResourceUri::new("mem://samples/draft").unwrap(), "tenant-a"),
        Implementation::new("sample", "1"),
        &[EVENTS.into(), FILES.into()],
    )
    .await
    .unwrap();
    assert_eq!(client.negotiation().extensions(), &[EVENTS]);
    let response = client
        .request(
            EVENTS,
            "events/list",
            json!({}),
            "experimental/2027-03-30/events.schema.json#/$defs/ListEventsResult",
        )
        .await
        .unwrap();
    assert_eq!(response, json!({"resultType":"complete","events":[]}));
    assert!(
        client
            .request(
                FILES,
                "tools/call",
                json!({}),
                "experimental/2027-03-30/files.schema.json#/$defs/UploadRequiredResult"
            )
            .await
            .is_err()
    );
    client.close().await.unwrap();
    server.cancel().await.unwrap();
}
