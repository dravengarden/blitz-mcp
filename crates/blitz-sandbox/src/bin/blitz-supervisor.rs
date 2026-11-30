//! blitz-supervisor: long-lived run supervisor.
//!
//! Started by the runtime inside its own fresh delegated systemd scope, so it
//! lives outside the caller's cgroup and keeps enforcing deadlines if the
//! caller dies. Protocol: one bounded JSON request per stdin line, one JSON
//! verdict per stdout line. Request: {"argv":[...],"stdin_b64":"...","limits":{...}}.

use std::io::{BufRead, Read, Write};
use std::time::Duration;

use blitz_sandbox::supervisor::{Delegated, Limits, Verdict};
use serde_json::{Value, json};

/// Program source is capped at 32 KiB by the profile; leave room for base64
/// and framing.
const MAX_REQUEST: u64 = 256 * 1024;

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
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    loop {
        let mut line = Vec::new();
        match (&mut input)
            .take(MAX_REQUEST + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let reply = if line.len() as u64 > MAX_REQUEST || line.last() != Some(&b'\n') {
            // Oversized or truncated control frame: stop serving (fail closed).
            let _ = writeln!(out, "{}", json!({"verdict": "invalid_request"}));
            break;
        } else {
            match serde_json::from_slice::<Value>(&line) {
                Ok(req) => handle(&mut sup, &req),
                Err(_) => json!({"verdict": "invalid_request"}),
            }
        };
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
        if !sup.healthy() {
            break;
        }
    }
}

fn bounded(l: &Value, key: &str, min: u64, max: u64) -> Option<u64> {
    l[key].as_u64().filter(|v| (min..=max).contains(v))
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
    let l = &req["limits"];
    let limits = (|| {
        Some(Limits {
            memory_bytes: bounded(l, "memory_bytes", 16 << 20, 4 << 30)?,
            pids: bounded(l, "pids", 1, 1024)?,
            cpu_quota_us: bounded(l, "cpu_quota_us", 1_000, 10_000_000)?,
            cpu_period_us: bounded(l, "cpu_period_us", 1_000, 1_000_000)?,
            timeout: Duration::from_millis(bounded(l, "timeout_ms", 1, 600_000)?),
            max_output: bounded(l, "max_output", 1, 16 << 20)? as usize,
        })
    })();
    let (Some(limits), false) = (limits, argv.is_empty()) else {
        return json!({"verdict": "invalid_request"});
    };
    let Some(stdin) = blitz_sandbox::b64::decode_strict(req["stdin_b64"].as_str().unwrap_or(""))
    else {
        return json!({"verdict": "invalid_request"});
    };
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
