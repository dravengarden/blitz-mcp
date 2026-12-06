//! Live HTTP smoke test, including a process restart with the same task store.

use blitz_mcp::{
    client::{Client, ClientOptions},
    mrtr::continue_tool,
    observability::TraceContext,
    protocol::{ResourceUri, SkillUri, TaskId, decode_contents, from_json, to_json},
};
use rmcp::{
    ClientHandler,
    model::{
        CallToolRequestParams, CallToolResponse, ClientConfig, Implementation, InputResponses,
        TaskPayload, TaskStatus,
    },
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
};

struct SmokeClient;

impl ClientHandler for SmokeClient {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(from_json(json!({
            "extensions":{"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/tasks":{}},
            "elicitation":{"form":{}}
        })).unwrap(), Implementation::new("ops-smoke", "0.1.0"))
    }
}

async fn start(path: &Path) -> (Child, String) {
    let mut process = Command::new(env!("CARGO_BIN_EXE_blitz-ops-example"))
        .arg("0")
        .arg(path)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
    let endpoint = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .expect("server startup timeout")
        .unwrap()
        .expect("server did not start");
    assert!(endpoint.starts_with("http://127.0.0.1:"));
    (process, endpoint)
}

async fn connect(endpoint: &str) -> Client<SmokeClient> {
    let mut options = ClientOptions::new(ResourceUri::new(endpoint).unwrap(), "local-demo");
    options.timeout = Duration::from_secs(5);
    Client::connect(
        SmokeClient,
        StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(
            endpoint,
        )),
        options,
    )
    .await
    .unwrap()
}

async fn summary(client: &Client<SmokeClient>, params: CallToolRequestParams) -> Value {
    let CallToolResponse::Complete(result) = client.call_tool_once(params).await.unwrap() else {
        panic!("expected complete result")
    };
    assert_ne!(result.is_error, Some(true));
    result.structured_content.unwrap()
}

async fn trace_count(client: &Client<SmokeClient>) -> u64 {
    let read = client
        .read_resource(&ResourceUri::new("mem://ops/trace-count").unwrap())
        .await
        .unwrap();
    let bytes = decode_contents(&to_json(&read.contents[0]).unwrap(), 1024).unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    value["remoteParents"].as_u64().unwrap()
}

async fn skills_and_overflow(client: &mut Client<SmokeClient>) {
    let discovered = client.discover().await.unwrap();
    assert_eq!(discovered.supported_versions[0].as_str(), "2026-07-28");
    assert!(discovered.capabilities.supports_skills());
    assert!(discovered.capabilities.supports_tasks());
    let list = client.list_skills(None).await.unwrap();
    assert_eq!(list.skills.len(), 1);
    let uri = SkillUri::new("skill://ops-review/SKILL.md").unwrap();
    let skill = client.get_skill(&uri).await.unwrap().skill;
    let bytes = client
        .verified_skill_file(&skill, &ResourceUri::new(uri.as_str()).unwrap())
        .await
        .unwrap();
    assert!(
        String::from_utf8(bytes)
            .unwrap()
            .contains("Operations review")
    );
    let guide = client
        .verified_skill_file(
            &skill,
            &ResourceUri::new("skill://ops-review/references/reporting.md").unwrap(),
        )
        .await
        .unwrap();
    assert!(String::from_utf8(guide).unwrap().contains("exceptions"));
    let before = trace_count(client).await;
    client.set_trace(
        TraceContext::extract(&json!({
            "traceparent":"00-11111111111111111111111111111111-2222222222222222-01",
            "tracestate":"sample=local"
        }))
        .unwrap(),
    );
    let CallToolResponse::Complete(overflow) = client
        .call_tool_once(CallToolRequestParams::new("export_report"))
        .await
        .unwrap()
    else {
        panic!("expected complete result")
    };
    assert_eq!(
        overflow.structured_content.as_ref().unwrap()["overflow"],
        true
    );
    assert_eq!(overflow.content.len(), 1);
    let link = overflow.content[0]
        .as_resource_link()
        .expect("overflow must link the full result");
    let full = client.read_link(link).await.unwrap();
    assert_eq!(full.cache_scope, Some(rmcp::model::CacheScope::Private));
    let bytes = decode_contents(&to_json(&full.contents[0]).unwrap(), 16 * 1024).unwrap();
    let report: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        report["structuredContent"]["rows"]
            .as_array()
            .unwrap()
            .len(),
        128
    );
    assert_eq!(report["structuredContent"]["synthetic"], true);
    assert_eq!(trace_count(client).await, before + 1);
    client.set_trace(None);
}

fn purge(id: &str) -> CallToolRequestParams {
    CallToolRequestParams::new("purge_snapshot")
        .with_arguments(from_json(json!({"snapshotId":id})).unwrap())
}

fn answer(action: Value) -> InputResponses {
    BTreeMap::from([("confirm".into(), action)])
}

async fn confirmation(client: &Client<SmokeClient>) {
    let original = purge("draft-001");
    let CallToolResponse::InputRequired(required) =
        client.call_tool_once(original.clone()).await.unwrap()
    else {
        panic!("purge must not execute on the first round")
    };
    let requests = required.input_requests.as_ref().unwrap();
    assert_eq!(
        to_json(&requests["confirm"]).unwrap()["params"]["mode"],
        "form"
    );
    assert_eq!(
        summary(client, CallToolRequestParams::new("snapshot_status")).await["snapshots"],
        json!(["draft-001", "draft-002"])
    );
    let declined =
        continue_tool(&original, &required, answer(json!({"action":"decline"}))).unwrap();
    assert_eq!(summary(client, declined).await["removed"], false);
    // A separate, explicit confirmation round for the later decision.
    let CallToolResponse::InputRequired(required) =
        client.call_tool_once(original.clone()).await.unwrap()
    else {
        panic!("expected a new confirmation round")
    };
    let accept = answer(json!({"action":"accept","content":{"approved":true}}));
    let wrong_target = continue_tool(&purge("draft-002"), &required, accept.clone()).unwrap();
    assert!(client.call_tool_once(wrong_target).await.is_err());
    let tampered = original
        .clone()
        .with_request_state("invalid")
        .with_input_responses(accept.clone());
    assert!(client.call_tool_once(tampered).await.is_err());
    assert_eq!(
        summary(client, CallToolRequestParams::new("snapshot_status")).await["snapshots"],
        json!(["draft-001", "draft-002"])
    );
    let confirmed = continue_tool(&original, &required, accept).unwrap();
    assert_eq!(summary(client, confirmed.clone()).await["removed"], true);
    assert_eq!(summary(client, confirmed).await["removed"], false);
    assert_eq!(
        summary(client, CallToolRequestParams::new("snapshot_status")).await["snapshots"],
        json!(["draft-002"])
    );
}

async fn start_report(client: &Client<SmokeClient>) -> TaskId {
    let CallToolResponse::Task(handle) = client
        .call_tool_once(CallToolRequestParams::new("start_report"))
        .await
        .unwrap()
    else {
        panic!("expected task handle")
    };
    TaskId::new(handle.task.task_id).unwrap()
}

async fn reports(client: &Client<SmokeClient>) -> TaskId {
    let id = start_report(client).await;
    let task = client.wait_task(&id, Duration::from_secs(5)).await.unwrap();
    assert_eq!(task.task.status(), TaskStatus::InputRequired);
    client
        .update_task(
            &task,
            BTreeMap::from([(
                "scope".into(),
                json!({"action":"accept","content":{"scope":"exceptions"}}),
            )]),
        )
        .await
        .unwrap();
    let result = client.wait_task(&id, Duration::from_secs(5)).await.unwrap();
    let TaskPayload::Completed { result } = result.task.payload else {
        panic!("report did not finish")
    };
    assert_eq!(
        to_json(&result).unwrap()["structuredContent"],
        json!({"generated":true,"scope":"exceptions","rows":16})
    );
    assert!(client.cancel_task(&id).await.is_err());
    let cancelled = start_report(client).await;
    client.cancel_task(&cancelled).await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let result = client.get_task(&cancelled).await.unwrap();
            if result.task.status().is_terminal() {
                break result.task.status();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(status, TaskStatus::Cancelled);
    id
}

#[tokio::test]
async fn local_operations_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.sqlite");
    let (mut server, endpoint) = start(&path).await;
    let mut client = connect(&endpoint).await;
    skills_and_overflow(&mut client).await;
    confirmation(&client).await;
    let finished = reports(&client).await;
    client.close().await.unwrap();
    server.kill().await.unwrap();
    // New process, no MCP session or in-memory task registry carried over.
    let (mut restarted, endpoint) = start(&path).await;
    let client = connect(&endpoint).await;
    let persisted = client.get_task(&finished).await.unwrap();
    let TaskPayload::Completed { result } = persisted.task.payload else {
        panic!("terminal task lost on restart")
    };
    assert_eq!(to_json(&result).unwrap()["structuredContent"]["rows"], 16);
    client.close().await.unwrap();
    restarted.kill().await.unwrap();
}
