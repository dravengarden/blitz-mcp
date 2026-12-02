use std::sync::Mutex;
use std::time::Instant;

use blitz_core::ingress::{Canon, to_json};
use blitz_core::writes::{OperationId, WriteError};
use blitz_sandbox::broker::{CallContext, Grant, Handler, HandlerError, Output, Refusal, Scope};
use blitz_server::{ActionExecutor, ExecuteOutcome};
use serde_json::{Value, json};

use crate::{SCOPE, failure, upstream::Client};

const ORIGIN: &str = "http://127.0.0.1:45181";
const DOMAIN: &str = "queue";

pub struct Browser(pub Mutex<Client>);

fn valid_id(id: &str) -> bool {
    id.strip_prefix("EX-")
        .is_some_and(|rest| rest.len() == 3 && rest.bytes().all(|byte| byte.is_ascii_digit()))
}

fn valid_path(path: &str) -> bool {
    page_path(path) || path.strip_prefix("/exception/").is_some_and(valid_id)
}

fn browser_call(
    client: &mut Client,
    tool: &str,
    args: Value,
    action: bool,
) -> Result<String, &'static str> {
    let output = client.request(
        "tools/call",
        json!({
            "name": tool, "arguments": args, "_meta": {"benchmark_action": action}
        }),
    )?;
    if output["isError"] == true {
        return Err("backend_error");
    }
    output["content"]
        .as_array()
        .ok_or("backend_error")?
        .iter()
        .map(|block| block["text"].as_str().ok_or("backend_error"))
        .collect::<Result<Vec<_>, _>>()
        .map(|text| text.join("\n"))
}

fn navigate(client: &mut Client, path: &str, action: bool) -> Result<String, &'static str> {
    browser_call(
        client,
        "browser_navigate",
        json!({"url": format!("{ORIGIN}{path}")}),
        action,
    )
}

fn page_path(path: &str) -> bool {
    matches!(path, "/queue?page=1" | "/queue?page=2" | "/queue?page=3")
}

fn page_rows(snapshot: &str) -> Result<Vec<Value>, &'static str> {
    let cells = snapshot
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            line.strip_prefix("- cell \"")?
                .split_once("\" [ref=")
                .map(|(value, _)| value)
        })
        .collect::<Vec<_>>();
    if cells.len() != 24 {
        return Err("backend_error");
    }
    cells
        .as_chunks::<6>()
        .0
        .iter()
        .map(|[id, region, category, age, approved, status]| {
            let approved = match *approved {
                "yes" => true,
                "no" => false,
                _ => return Err("backend_error"),
            };
            if !valid_id(id)
                || age.parse::<u32>().is_err()
                || !matches!(*status, "pending" | "resolved")
            {
                return Err("backend_error");
            }
            Ok(json!({
                "id": id, "region": region, "category": category, "ageDays": age,
                "approved": approved, "status": status,
            }))
        })
        .collect()
}

impl Handler for Browser {
    fn authorize(
        &self,
        grant: &Grant,
        operation: &str,
        _: &Canon,
        _: Instant,
    ) -> Result<Scope, Refusal> {
        if !matches!(
            operation,
            "queue.open" | "queue.open_direct" | "queue.snapshot" | "queue.page"
        ) || !grant.scopes.iter().any(|scope| scope == SCOPE)
        {
            return Err(Refusal::PermissionDenied);
        }
        Ok(Scope {
            scopes: vec![SCOPE.into()],
        })
    }

    fn call(
        &self,
        operation: &str,
        args: &Canon,
        context: &CallContext,
    ) -> Result<Output, HandlerError> {
        if !context.scope.scopes.iter().any(|scope| scope == SCOPE) {
            return Err(failure("permission_denied"));
        }
        let mut client = self.0.lock().map_err(|_| failure("backend_error"))?;
        if Instant::now() >= context.deadline {
            return Err(failure("deadline_exceeded"));
        }
        let args = to_json(args);
        let text = match operation {
            "queue.page" | "queue.open" | "queue.open_direct" => {
                let path = args["path"]
                    .as_str()
                    .filter(|path| {
                        if operation == "queue.page" {
                            page_path(path)
                        } else {
                            valid_path(path)
                        }
                    })
                    .ok_or_else(|| failure("permission_denied"))?;
                navigate(&mut client, path, false)
            }
            "queue.snapshot" => browser_call(&mut client, "browser_snapshot", json!({}), false),
            _ => return Err(failure("permission_denied")),
        }
        .map_err(failure)?;
        let bytes_read = text.len() as u64;
        let (value, rows) = match operation {
            "queue.page" => {
                let records = page_rows(&text).map_err(failure)?;
                let count = records.len() as u64;
                (Value::Array(records), count)
            }
            "queue.open_direct" => (json!({"snapshot": text}), 1),
            _ => (Value::String(text), 1),
        };
        let encoded_len = serde_json::to_vec(&value)
            .map_err(|_| failure("backend_error"))?
            .len() as u64;
        if bytes_read.max(encoded_len) > context.max_bytes {
            return Err(failure("result_too_large"));
        }
        Ok(Output {
            value,
            rows,
            bytes_read,
        })
    }
}

fn reject(code: &str, hint: &str) -> ExecuteOutcome {
    ExecuteOutcome::Rejected {
        error: WriteError::non_retryable(code, hint),
        receipt: None,
    }
}

fn done(id: &str) -> ExecuteOutcome {
    ExecuteOutcome::Done {
        value: json!({"id": id, "status": "resolved"}),
        receipt: None,
    }
}

impl ActionExecutor for Browser {
    fn authorize(
        &self,
        action: &str,
        _arguments: &Canon,
        grant: &Grant,
        _deadline: Instant,
    ) -> Result<Scope, Refusal> {
        if action != "queue.resolve" || !grant.scopes.iter().any(|scope| scope == SCOPE) {
            return Err(Refusal::PermissionDenied);
        }
        Ok(Scope {
            scopes: vec![SCOPE.into()],
        })
    }

    fn execute(
        &self,
        action: &str,
        args: &Canon,
        operation: Option<&OperationId>,
        grant: &Grant,
        deadline: Instant,
    ) -> ExecuteOutcome {
        if action != "queue.resolve" || !grant.scopes.iter().any(|scope| scope == SCOPE) {
            return reject("permission_denied", "Outside benchmark scope");
        }
        let Some(operation) = operation else {
            return reject("invalid_argument", "Provide a stable operation identifier");
        };
        let args = to_json(args);
        let Some(id) = args["id"].as_str().filter(|id| valid_id(id)) else {
            return reject("invalid_argument", "Provide a record ID");
        };
        let Ok(mut client) = self.0.lock() else {
            return reject("backend_error", "Browser unavailable");
        };
        let path = format!("/exception/{id}");
        if Instant::now() >= deadline {
            return reject("deadline_exceeded", "Browser deadline reached");
        }
        let Ok(snapshot) = navigate(&mut client, &path, true) else {
            return reject("backend_error", "Could not open record");
        };
        if snapshot.contains("Status: resolved") {
            return done(id);
        }
        if !snapshot.contains("Status: pending") || Instant::now() >= deadline {
            return reject("invalid_argument", "Could not identify a pending record");
        }
        let button = format!("button \"Resolve {id}\"");
        let target = snapshot
            .lines()
            .find(|line| line.contains(&button))
            .and_then(|line| line.split_once("[ref="))
            .and_then(|(_, tail)| tail.split_once(']'))
            .map(|(target, _)| target);
        let Some(target) = target else {
            return reject("backend_error", "Could not verify the record button");
        };
        let clicked = browser_call(
            &mut client,
            "browser_click",
            json!({"target":target, "element":format!("Resolve {id}")}),
            true,
        );
        if clicked.is_ok_and(|text| text.contains("Status: resolved")) {
            return done(id);
        }
        if Instant::now() < deadline
            && navigate(&mut client, &path, true)
                .is_ok_and(|text| text.contains("Status: resolved"))
        {
            return done(id);
        }
        ExecuteOutcome::Unknown {
            operation: Some(operation.as_str().into()),
            domain: Some(DOMAIN.into()),
            error: WriteError::non_retryable(
                "outcome_unknown",
                "Re-open the record before considering any retry",
            ),
        }
    }
}
