use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::Instant;

use blitz_core::ingress::{Canon, to_json};
use blitz_sandbox::broker::{CallContext, Grant, Handler, HandlerError, Output, Refusal, Scope};
use serde_json::{Value, json};

use crate::{SCOPE, failure};

pub struct GitHub(Mutex<Client>);

struct Client {
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Client {
    fn send(&mut self, msg: Value) -> std::io::Result<()> {
        writeln!(self.input, "{msg}")?;
        self.input.flush()
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, &'static str> {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))
            .map_err(|_| "upstream_io")?;
        loop {
            let mut line = String::new();
            if self
                .output
                .read_line(&mut line)
                .map_err(|_| "upstream_io")?
                == 0
            {
                return Err("upstream_closed");
            }
            let msg: Value = serde_json::from_str(&line).map_err(|_| "upstream_json")?;
            if msg["id"] == self.id {
                return msg.get("result").cloned().ok_or("upstream_error");
            }
        }
    }
}

impl GitHub {
    pub fn connect(mut command: Command) -> Result<Self, Box<dyn std::error::Error>> {
        let mut process = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = process.stdin.take().expect("piped stdin");
        let output = BufReader::new(process.stdout.take().expect("piped stdout"));
        let mut client = Client {
            process,
            input,
            output,
            id: 0,
        };
        let init = client.request(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25", "capabilities":{},
                "clientInfo":{"name":"blitz-github-bench","version":"1"}
            }),
        )?;
        if init["protocolVersion"] != "2025-11-25" {
            return Err("unexpected GitHub protocol".into());
        }
        client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(Self(Mutex::new(client)))
    }
}

fn tool(operation: &str) -> Option<&'static str> {
    match operation {
        "actions.list" | "github.actions_list" => Some("actions_list"),
        "actions.logs" | "github.job_logs" => Some("get_job_logs"),
        "pulls.read" | "github.pull_read" => Some("pull_request_read"),
        "repos.commit" | "github.commit" => Some("get_commit"),
        _ => None,
    }
}

impl Handler for GitHub {
    fn authorize(
        &self,
        grant: &Grant,
        operation: &str,
        _: &Canon,
        _: Instant,
    ) -> Result<Scope, Refusal> {
        if tool(operation).is_none() || !grant.scopes.iter().any(|scope| scope == SCOPE) {
            return Err(Refusal::PermissionDenied);
        }
        Ok(Scope {
            scopes: vec![SCOPE.into()],
        })
    }

    fn call(
        &self,
        operation: &str,
        arguments: &Canon,
        ctx: &CallContext,
    ) -> Result<Output, HandlerError> {
        if !ctx.scope.scopes.iter().any(|scope| scope == SCOPE) {
            return Err(failure("permission_denied"));
        }
        let tool = tool(operation).ok_or_else(|| failure("invalid_argument"))?;
        let arguments = to_json(arguments);
        if arguments["owner"] != "northstar"
            || !matches!(arguments["repo"].as_str(), Some("relay" | "schema"))
        {
            return Err(failure("permission_denied"));
        }
        let mut client = self.0.lock().map_err(|_| failure("upstream_io"))?;
        if Instant::now() >= ctx.deadline {
            return Err(failure("deadline_exceeded"));
        }
        let output = client
            .request("tools/call", json!({"name":tool,"arguments":arguments}))
            .map_err(failure)?;
        if output["isError"] == true {
            return Err(failure("upstream_error"));
        }
        let text = output["content"][0]["text"]
            .as_str()
            .ok_or_else(|| failure("upstream_result"))?;
        let value = Value::String(text.to_owned());
        Ok(Output {
            value,
            rows: 1,
            bytes_read: text.len() as u64,
        })
    }
}
