use std::process::Command;
use std::sync::Mutex;
use std::time::Instant;

use blitz_core::ingress::{Canon, to_json};
use blitz_sandbox::broker::{CallContext, Grant, Handler, HandlerError, Output, Refusal, Scope};
use serde_json::{Value, json};

use crate::{SCOPE, failure, upstream::Client};

pub struct GitHub(Mutex<Client>);

impl GitHub {
    pub fn connect(command: Command) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self(Mutex::new(Client::connect(command)?)))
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
