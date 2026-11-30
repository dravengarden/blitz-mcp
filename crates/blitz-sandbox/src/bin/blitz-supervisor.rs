//! blitz-supervisor: long-lived run supervisor (and, with `--launch`, the
//! trusted per-run launcher it spawns).
//!
//! Started by the runtime inside its own fresh delegated systemd scope, so it
//! lives outside the caller's cgroup and keeps enforcing deadlines if the
//! caller dies. Protocol: one bounded JSON request per stdin line, one JSON
//! verdict per stdout line, correlated by `id`.

use std::io::{BufRead, Read, Write};
use std::time::{Duration, Instant};

use blitz_sandbox::supervisor::{Delegated, Limits, Verdict, launch_main, monotonic_ns};
use serde_json::{Value, json};

/// Program source is capped at 32 KiB by the profile; leave room for base64
/// and framing.
const MAX_REQUEST: u64 = 256 * 1024;
/// Furthest permitted deadline from now.
const MAX_HORIZON_NS: u64 = 600 * 1_000_000_000;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--launch") {
        launch_main(&args[1..]);
    }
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
        if line.len() as u64 > MAX_REQUEST || line.last() != Some(&b'\n') {
            let _ = writeln!(out, "{}", json!({"verdict": "invalid_request"}));
            break;
        }
        let reply = match serde_json::from_slice::<Value>(&line) {
            Ok(req) => {
                let mut v = handle(&mut sup, &req);
                v["id"] = req["id"].clone();
                v
            }
            Err(_) => json!({"verdict": "invalid_request"}),
        };
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
        if !sup.healthy() {
            // Keep trying to clean up retained processes and groups between
            // requests; runs stay refused.
            sup.cleanup(Instant::now() + Duration::from_millis(50));
        }
    }
    // Input closed: remain the owner until everything retained is cleaned up.
    while !sup.cleanup(Instant::now() + Duration::from_secs(1)) {}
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
    let now = monotonic_ns();
    let limits = (|| {
        Some(Limits {
            memory_bytes: bounded(l, "memory_bytes", 16 << 20, 4 << 30)?,
            pids: bounded(l, "pids", 1, 1024)?,
            cpu_quota_us: bounded(l, "cpu_quota_us", 1_000, 10_000_000)?,
            cpu_period_us: bounded(l, "cpu_period_us", 1_000, 1_000_000)?,
            deadline_ns: bounded(
                l,
                "deadline_ns",
                now.saturating_add(1),
                now.saturating_add(MAX_HORIZON_NS),
            )?,
            max_output: bounded(l, "max_output", 1, 16 << 20)? as usize,
            diagnostics: l["diagnostics"].as_bool().unwrap_or(false),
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
        Verdict::Failed {
            exit,
            signal,
            diagnostic,
        } => {
            json!({"verdict": "failed", "exit": exit, "signal": signal, "diagnostic_b64": blitz_sandbox::b64::encode(&diagnostic)})
        }
        Verdict::Deadline => json!({"verdict": "deadline"}),
        Verdict::OutputTooLarge => json!({"verdict": "output_too_large"}),
        Verdict::ContainmentFailure(e) => json!({"verdict": "containment_failure", "error": e}),
    }
}
