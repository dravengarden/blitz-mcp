//! Live synthetic interop helper using the same fixture vocabulary and
//! method-oriented flags as the Go and TypeScript helpers.

mod support;

use axum::{Router, http::header::CONTENT_TYPE, routing::get};
use blitz_mcp::{
    client::{Client, ClientOptions},
    discovery::{AiCatalog, RegistryServer, SERVER_CARD_MEDIA_TYPE, ServerCard},
    protocol::{ResourceUri, SkillUri, TaskId, from_json, parse_json, serve_stateless, to_json},
};
use rmcp::{
    model::{CallToolRequestParams, InputRequests, InputResponses},
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
        streamable_http_server::StreamableHttpServerConfig,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap, error::Error, io::Write, net::SocketAddr, process::Stdio, time::Duration,
};
use support::{
    DEMO_SKILL_URI, Demo, DemoClient, NOTES_URI, PRINCIPAL, http_service, response_value,
};

type ExampleResult<T> = Result<T, Box<dyn Error + Send + Sync>>;
type Flags = BTreeMap<String, String>;

#[tokio::main]
async fn main() -> ExampleResult<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("server" | "serve") => match args.get(1).map(String::as_str) {
            Some("--stdio") => serve_stdio().await,
            Some("--port") => {
                let port: u16 = args.get(2).ok_or("missing port")?.parse()?;
                serve_http(&format!("127.0.0.1:{port}")).await
            }
            None | Some("--http") => serve_http("127.0.0.1:0").await,
            Some(address) => serve_http(address).await,
        },
        Some("client" | "probe") if args.get(1).is_some_and(|value| value == "--stdio") => {
            run_stdio(
                args.get(2).ok_or("missing stdio fixture command")?,
                &args[3..],
                &Flags::new(),
            )
            .await
        }
        Some("client" | "probe") if args.len() >= 2 => {
            let mut flags = Flags::new();
            if let Some(tool) = args.get(2) {
                flags.insert("method".into(), "tools/call".into());
                flags.insert("tool".into(), tool.clone());
                if let Some(arguments) = args.get(3) {
                    let arguments = parse_json(arguments.as_bytes(), 64 * 1024)?;
                    flags.insert(
                        "params".into(),
                        json!({"name":tool,"arguments":arguments}).to_string(),
                    );
                }
            }
            run_http(&args[1], &flags).await
        }
        _ => run_flags(&parse_flags(&args)?).await,
    }
}

fn parse_flags(args: &[String]) -> ExampleResult<Flags> {
    let mut flags = Flags::new();
    let mut remaining = args.iter();
    while let Some(argument) = remaining.next() {
        let argument = argument.trim_start_matches('-');
        let (name, value) = match argument.split_once('=') {
            Some((name, value)) => (name, value.to_owned()),
            None if argument == "preview" => (argument, "true".into()),
            None => (
                argument,
                remaining.next().ok_or("missing flag value")?.clone(),
            ),
        };
        if !matches!(
            name,
            "mode"
                | "transport"
                | "addr"
                | "endpoint"
                | "method"
                | "params"
                | "uri"
                | "tool"
                | "text"
                | "preview"
        ) {
            return Err("unknown interop flag".into());
        }
        if flags.insert(name.into(), value).is_some() {
            return Err("duplicate interop flag".into());
        }
    }
    Ok(flags)
}

fn flag<'a>(flags: &'a Flags, key: &str, default: &'a str) -> &'a str {
    flags.get(key).map_or(default, String::as_str)
}

async fn run_flags(flags: &Flags) -> ExampleResult<()> {
    if flag(flags, "preview", "false") != "false" {
        return Err("draft projections use the explicit experimental Rust API, not the stable interop server".into());
    }
    match (
        flag(flags, "mode", "server"),
        flag(flags, "transport", "stdio"),
    ) {
        ("server", "stdio") => serve_stdio().await,
        ("server", "http") => serve_http(flag(flags, "addr", "127.0.0.1:8080")).await,
        ("client", "http") => {
            let mut flags = flags.clone();
            flags
                .entry("method".into())
                .or_insert_with(|| "tools/call".into());
            run_http(
                flag(&flags, "endpoint", "http://127.0.0.1:8080/mcp"),
                &flags,
            )
            .await
        }
        ("client", "stdio") => {
            let mut flags = flags.clone();
            flags
                .entry("method".into())
                .or_insert_with(|| "tools/call".into());
            let binary = std::env::current_exe()?;
            run_stdio(
                binary.to_str().ok_or("non-UTF8 executable path")?,
                &["server".into(), "--stdio".into()],
                &flags,
            )
            .await
        }
        _ => Err("expected mode=server/client and transport=http/stdio".into()),
    }
}

async fn serve_stdio() -> ExampleResult<()> {
    let demo = Demo::new()?;
    serve_stateless(demo.clone(), rmcp::transport::stdio())?
        .waiting()
        .await?;
    demo.wait_workers().await;
    let _ = demo.traced_calls();
    Ok(())
}

async fn serve_http(address: &str) -> ExampleResult<()> {
    let address: SocketAddr = address.parse()?;
    if !address.ip().is_loopback() {
        return Err("synthetic interop server must use loopback".into());
    }
    let demo = Demo::new()?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    let service = http_service(demo.clone(), StreamableHttpServerConfig::default())?;
    let card = ServerCard::remote(
        "example.test/blitz-interop",
        "2.0.0",
        "Synthetic interop server",
        "https://example.test/mcp",
    )?;
    let catalog = AiCatalog::entries(vec![
        json!({"identifier":"urn:air:example.test:mcp:blitz","type":SERVER_CARD_MEDIA_TYPE,"data":card.as_json()}),
    ])?;
    let registry = RegistryServer::remote(
        "example.test/blitz-interop",
        "2.0.0",
        "Synthetic interop server",
        "https://example.test/mcp",
    )?;
    let card = card.emit()?;
    let catalog = catalog.emit()?;
    let registry = registry.emit()?;
    let router = Router::new()
        .route_service("/mcp", service)
        .route(
            "/mcp/server-card",
            get(move || async { ([(CONTENT_TYPE, SERVER_CARD_MEDIA_TYPE)], card) }),
        )
        .route(
            "/.well-known/ai-catalog.json",
            get(move || async { ([(CONTENT_TYPE, "application/json")], catalog) }),
        )
        .route(
            "/server.json",
            get(move || async { ([(CONTENT_TYPE, "application/json")], registry) }),
        );
    println!(
        "{}",
        json!({"endpoint":format!("http://{}/mcp",listener.local_addr()?),"protocolVersion":blitz_mcp::protocol::VERSION})
    );
    std::io::stdout().flush()?;
    axum::serve(listener, router).await?;
    demo.wait_workers().await;
    Ok(())
}

async fn run_http(endpoint: &str, flags: &Flags) -> ExampleResult<()> {
    let options = ClientOptions::new(ResourceUri::new(endpoint)?, PRINCIPAL);
    let client = Client::connect(
        DemoClient,
        StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(
            endpoint,
        )),
        options,
    )
    .await?;
    run_probe(client, flags).await
}

async fn run_stdio(command: &str, args: &[String], flags: &Flags) -> ExampleResult<()> {
    let mut child = tokio::process::Command::new(command)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let transport = (
        child.stdout.take().ok_or("missing stdout")?,
        child.stdin.take().ok_or("missing stdin")?,
    );
    let mut options = ClientOptions::new(ResourceUri::new("mem://samples/stdio")?, PRINCIPAL);
    options.timeout = Duration::from_secs(10);
    let outcome = match Client::connect(DemoClient, transport, options).await {
        Ok(client) => run_probe(client, flags).await,
        Err(error) => Err(error.into()),
    };
    if tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .is_err()
    {
        child.kill().await?;
        child.wait().await?;
    }
    outcome
}

async fn run_probe(client: Client<DemoClient>, flags: &Flags) -> ExampleResult<()> {
    let result = probe(&client, flags).await;
    client.close().await?;
    println!("{}", serde_json::to_string(&result?)?);
    Ok(())
}

fn sample_inputs(requests: InputRequests) -> blitz_mcp::client::Result<InputResponses> {
    let mut responses = BTreeMap::new();
    // This callback is only for deterministic synthetic input fixtures;
    // it is not an approval policy for production servers.
    for (id, request) in requests {
        let wire = to_json(&request)?;
        let fields = &wire["params"]["requestedSchema"]["properties"];
        let response = if wire["params"]["mode"] == "url" {
            json!({"action":"accept"})
        } else if fields.get("approved").is_some() {
            json!({"action":"accept","content":{"approved":true}})
        } else if fields.get("title").is_some() {
            json!({"action":"accept","content":{"title":"Sample report"}})
        } else {
            json!({"action":"decline"})
        };
        responses.insert(id, response);
    }
    Ok(responses)
}

async fn probe(client: &Client<DemoClient>, flags: &Flags) -> ExampleResult<Value> {
    let Some(method) = flags.get("method").map(String::as_str) else {
        return aggregate(client).await;
    };
    let provided = flags
        .get("params")
        .map(|value| parse_json(value.as_bytes(), 64 * 1024))
        .transpose()?;
    let target = flag(flags, "uri", DEMO_SKILL_URI);
    let cursor = provided
        .as_ref()
        .and_then(|p| p["cursor"].as_str())
        .map(str::to_owned);
    let result = match method {
        "server/discover" => to_json(&client.discover().await?)?,
        "tools/list" => to_json(&client.list_tools(cursor).await?)?,
        "resources/list" => to_json(&client.list_resources(cursor).await?)?,
        "resources/templates/list" => to_json(&client.list_templates(cursor).await?)?,
        "skills/list" => to_json(&client.list_skills(cursor).await?)?,
        "skills/get" => to_json(&client.get_skill(&SkillUri::new(target)?).await?)?,
        "resources/read" => to_json(&client.read_resource(&ResourceUri::new(target)?).await?)?,
        "resources/directory/read" => {
            to_json(&client.read_directory(&ResourceUri::new(target)?).await?)?
        }
        "tools/call" => {
            let params:CallToolRequestParams = from_json(provided.unwrap_or_else(||
                json!({"name":flag(flags,"tool","echo"),"arguments":{"text":flag(flags,"text","hello")}})))?;
            response_value(
                client
                    .call_tool_with_inputs(params, |requests| {
                        std::future::ready(sample_inputs(requests))
                    })
                    .await?,
            )?
        }
        "tasks/get" => to_json(&client.get_task(&TaskId::new(target)?).await?)?,
        "tasks/cancel" => {
            client.cancel_task(&TaskId::new(target)?).await?;
            json!({"resultType":"complete"})
        }
        "tasks/update" => {
            let params = provided.ok_or("missing task update parameters")?;
            let id = TaskId::new(params["taskId"].as_str().unwrap_or(target))?;
            let task = client.get_task(&id).await?;
            client
                .update_task(&task, from_json(params["inputResponses"].clone())?)
                .await?;
            json!({"resultType":"complete"})
        }
        _ => return Err("unsupported stable interop method".into()),
    };
    Ok(result)
}

async fn aggregate(client: &Client<DemoClient>) -> ExampleResult<Value> {
    let discover = client.discover().await?;
    let tools = client.list_tools(None).await?;
    let params = from_json(json!({"name":"echo","arguments":{"text":"Sample interop message."}}))?;
    let echo = response_value(client.call_tool_once(params).await?)?;
    let resource = client.read_resource(&ResourceUri::new(NOTES_URI)?).await?;
    let mut skills = Vec::new();
    if discover.capabilities.supports_skills() {
        for skill in client.list_skills(None).await?.skills {
            client
                .verified_skill_file(&skill, &ResourceUri::new(&skill.uri)?)
                .await?;
            skills.push(skill.uri);
        }
    }
    Ok(json!({
        "protocolVersion":blitz_mcp::protocol::VERSION,
        "tools":tools.tools.iter().map(|tool|tool.name.as_ref()).collect::<Vec<_>>(),
        "echo":echo["structuredContent"],"resource":resource.contents,"skills":skills
    }))
}
