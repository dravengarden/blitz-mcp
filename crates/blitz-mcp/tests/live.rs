//! End-to-end SDK client/server tests over duplex streams and Streamable HTTP.

#![cfg(all(
    feature = "client",
    feature = "skills",
    feature = "resources",
    feature = "discovery",
    feature = "mrtr",
    feature = "tasks",
    feature = "observability",
    feature = "ui"
))]

#[path = "../examples/support/mod.rs"]
mod support;

use blitz_mcp::{
    client::{Client, ClientOptions},
    observability::TraceContext,
    protocol::{ResourceUri, SkillUri, TaskId, decode_contents, serve_stateless, to_json},
};
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, ServerNotification, SubscriptionFilter, TaskStatus,
    },
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
        streamable_http_server::StreamableHttpServerConfig,
    },
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use support::{Demo, DemoClient, PRINCIPAL, REPORT_URI, SKILL_URI, http_service, response_value};

fn options(origin: &str) -> ClientOptions {
    let mut options = ClientOptions::new(ResourceUri::new(origin).unwrap(), PRINCIPAL);
    options.timeout = Duration::from_secs(5);
    options.trace = TraceContext::extract(&json!({
        "traceparent":"00-11111111111111111111111111111111-2222222222222222-01",
        "tracestate":"sample=test","baggage":"sample.region=test"
    }))
    .unwrap();
    options
}

async fn core_roundtrip(client: &Client<DemoClient>) {
    let discover = client.discover().await.unwrap();
    assert_eq!(discover.supported_versions.len(), 1);
    assert_eq!(discover.supported_versions[0].as_str(), "2026-07-28");
    assert!(discover.capabilities.supports_skills());
    let list = client.list_tools(None).await.unwrap();
    assert!(
        list.tools
            .windows(2)
            .all(|pair| pair[0].name < pair[1].name)
    );
    let response = response_value(
        client
            .call_tool_once(CallToolRequestParams::new("lookup"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(response["structuredContent"]["found"], true);

    let skill = client
        .get_skill(&SkillUri::new(SKILL_URI).unwrap())
        .await
        .unwrap()
        .skill;
    assert_eq!(client.list_skills(None).await.unwrap().skills.len(), 2);
    let blob = client
        .verified_skill_file(
            &skill,
            &ResourceUri::new("skill://samples/sample-notes/assets/sample.bin").unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blob, vec![0, 1, 2, 255]);
    let guide = client
        .verified_skill_file(&skill, &ResourceUri::new(SKILL_URI).unwrap())
        .await
        .unwrap();
    assert!(guide.starts_with(b"---\n"));
    let dir = client
        .read_directory(&ResourceUri::new("skill://samples/sample-notes").unwrap())
        .await
        .unwrap();
    assert_eq!(dir.resources.len(), 3);
    let resolved = client
        .read_resource(&ResourceUri::new(REPORT_URI).unwrap())
        .await
        .unwrap();
    assert_eq!(
        decode_contents(&to_json(&resolved.contents[0]).unwrap(), 1024).unwrap(),
        b"Sample report."
    );
    assert_eq!(
        client
            .list_templates(None)
            .await
            .unwrap()
            .resource_templates
            .len(),
        1
    );
    let page = client
        .read_resource(&ResourceUri::new(format!("{REPORT_URI}?start=1&limit=2")).unwrap())
        .await
        .unwrap();
    assert_eq!(to_json(&page.contents[0]).unwrap()["text"], "Page two.");

    let CallToolResponse::Complete(overflow) = client
        .call_tool_once(CallToolRequestParams::new("large"))
        .await
        .unwrap()
    else {
        panic!("expected complete result")
    };
    let link = overflow.content[0].as_resource_link().unwrap();
    let full = client.read_link(link).await.unwrap();
    let bytes = decode_contents(&to_json(&full.contents[0]).unwrap(), 4096).unwrap();
    let full: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        full["content"][0]["text"],
        "Sample report line. ".repeat(100)
    );

    let app = response_value(
        client
            .call_tool_once(CallToolRequestParams::new("app"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(app["structuredContent"]["count"], 1);
    let resource = client
        .read_resource(&ResourceUri::new("ui://samples/report.html").unwrap())
        .await
        .unwrap();
    let html = to_json(&resource.contents[0]).unwrap();
    assert_eq!(html["mimeType"], "text/html;profile=mcp-app");
    assert!(html["_meta"]["ui"]["csp"].is_object());
    assert!(!app.to_string().contains("<!doctype html>"));
}

async fn interactions(client: &Client<DemoClient>) {
    for name in ["ask_form", "ask_url"] {
        let result = client
            .call_tool_with_inputs(CallToolRequestParams::new(name), |requests| async move {
                assert_eq!(requests.len(), 1);
                let wire = to_json(&requests["choice-1"]).unwrap();
                let response = if wire["params"]["mode"] == "form" {
                    json!({"action":"accept","content":{"title":"Sample report"}})
                } else {
                    json!({"action":"accept"})
                };
                Ok(BTreeMap::from([("choice-1".into(), response)]))
            })
            .await
            .unwrap();
        assert_eq!(
            response_value(result).unwrap()["structuredContent"]["accepted"],
            true
        );
    }

    let CallToolResponse::Task(handle) = client
        .call_tool_once(CallToolRequestParams::new("background_input"))
        .await
        .unwrap()
    else {
        panic!("expected task handle")
    };
    let id = TaskId::new(&handle.task.task_id).unwrap();
    let pending = client.get_task(&id).await.unwrap();
    assert_eq!(pending.task.status(), TaskStatus::InputRequired);
    client
        .update_task(
            &pending,
            BTreeMap::from([(
                "choice-1".into(),
                json!({"action":"accept","content":{"title":"Sample"}}),
            )]),
        )
        .await
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let result = client.get_task(&id).await.unwrap();
            if result.task.status().is_terminal() {
                break result.task.status();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(status, TaskStatus::Completed);
    assert!(client.cancel_task(&id).await.is_err());

    let CallToolResponse::Task(handle) = client
        .call_tool_once(CallToolRequestParams::new("background_input"))
        .await
        .unwrap()
    else {
        panic!("expected task handle")
    };
    let id = TaskId::new(handle.task.task_id).unwrap();
    client.cancel_task(&id).await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let task = client.get_task(&id).await.unwrap();
            if task.task.status().is_terminal() {
                break task.task.status();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(status, TaskStatus::Cancelled);
}

async fn subscriptions(client: &Client<DemoClient>) {
    let requested = SubscriptionFilter::builder()
        .resources_list_changed()
        .prompts_list_changed()
        .resource_subscriptions([REPORT_URI, "mem://samples/missing.txt"])
        .build();
    let mut stream = client.listen(requested).await.unwrap();
    assert_eq!(stream.acknowledged().prompts_list_changed, None);
    assert_eq!(
        stream.acknowledged().resource_subscriptions.as_deref(),
        Some(&[REPORT_URI.to_owned()][..])
    );
    // The SDK acknowledges before entering the handler. Wait until the
    // broadcast receiver is attached, without losing the test's update.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let emitted = response_value(
                client
                    .call_tool_once(CallToolRequestParams::new("notify"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            if emitted["structuredContent"]["receivers"].as_u64().unwrap() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let notification = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ServerNotification::ResourceUpdatedNotification(notification) = notification else {
        panic!("unexpected notification")
    };
    assert_eq!(notification.params.uri, REPORT_URI);
    stream.cancel().await.unwrap();
}

#[tokio::test]
async fn live_duplex_all_domains() {
    let demo = Demo::new().unwrap();
    let (server_transport, client_transport) = tokio::io::duplex(256 * 1024);
    let server = serve_stateless(demo.clone(), server_transport).unwrap();
    let client = Client::connect(DemoClient, client_transport, options("mem://samples/stdio"))
        .await
        .unwrap();
    core_roundtrip(&client).await;
    interactions(&client).await;
    subscriptions(&client).await;
    assert!(demo.traced_calls() > 0);
    client.close().await.unwrap();
    server.cancel().await.unwrap();
    demo.wait_workers().await;
}

#[tokio::test]
async fn live_http_no_legacy_sessions() {
    let demo = Demo::new().unwrap();
    let config = StreamableHttpServerConfig::default();
    let cancellation = config.cancellation_token.clone();
    let service = http_service(demo.clone(), config).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let router = axum::Router::new().route_service("/mcp", service);
    let shutdown = cancellation.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });
    let client = Client::connect(
        DemoClient,
        StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(
            url.clone(),
        )),
        options(&url),
    )
    .await
    .unwrap();
    core_roundtrip(&client).await;
    interactions(&client).await;
    subscriptions(&client).await;
    client.close().await.unwrap();

    // Negative protocol tests on the synthetic loopback endpoint only.
    let response = reqwest::Client::new().post(&url)
        .header("Accept","application/json, text/event-stream")
        .header("Mcp-Protocol-Version","2025-11-25")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"sample","version":"1"}}}))
        .send().await.unwrap();
    assert!(response.headers().get("mcp-session-id").is_none());
    let body = response.text().await.unwrap();
    assert!(body.contains("\"error\""), "old handshake must fail");
    cancellation.cancel();
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    demo.wait_workers().await;
}
