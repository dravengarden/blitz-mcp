//! blitz-supervisor: long-lived run supervisor.
//!
//! Started by the core inside its own delegated systemd scope, so it lives
//! outside the core's cgroup and keeps enforcing deadlines if the core dies.
//! Protocol: one JSON request per stdin line, one JSON verdict per stdout line.
//! Request: {"argv":[...],"stdin_b64":"...","limits":{...}}.

use std::io::{BufRead, Write};
use std::time::Duration;

use blitz_sandbox::supervisor::{Delegated, Limits, Verdict};
use serde_json::{Value, json};

fn main() {
    let mut out = std::io::stdout().lock();
    let mut sup = match Delegated::init() {
        Ok(s) => s,
        Err(code) => {
            let _ = writeln!(out, "{}", json!({"ready": false, "error": code}));
            std::process::exit(1);
        }
    };
    let _ = writeln!(out, "{}", json!({"ready": true}));
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(req) => handle(&mut sup, &req),
            Err(_) => json!({"verdict": "invalid_request"}),
        };
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
    }
}

fn handle(sup: &mut Delegated, req: &Value) -> Value {
    let argv: Vec<String> = req["argv"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let stdin = blitz_sandbox::b64::decode(req["stdin_b64"].as_str().unwrap_or(""));
    let l = &req["limits"];
    let get = |k: &str, d: u64| l[k].as_u64().unwrap_or(d);
    let limits = Limits {
        memory_bytes: get("memory_bytes", 256 << 20),
        pids: get("pids", 32),
        cpu_quota_us: get("cpu_quota_us", 100_000),
        cpu_period_us: get("cpu_period_us", 100_000),
        timeout: Duration::from_millis(get("timeout_ms", 2_000)),
        max_output: get("max_output", 1 << 20) as usize,
    };
    if argv.is_empty() {
        return json!({"verdict": "invalid_request"});
    }
    match sup.run(&argv, &stdin, &limits) {
        Verdict::Completed { output } => {
            json!({"verdict": "completed", "output_b64": blitz_sandbox::b64::encode(&output)})
        }
        Verdict::Failed { exit } => json!({"verdict": "failed", "exit": exit}),
        Verdict::Deadline => json!({"verdict": "deadline"}),
        Verdict::OutputTooLarge => json!({"verdict": "output_too_large"}),
        Verdict::ContainmentFailure(e) => json!({"verdict": "containment_failure", "error": e}),
    }
}
