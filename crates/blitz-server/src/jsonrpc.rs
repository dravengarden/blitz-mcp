//! Transport-agnostic dual-era MCP JSON-RPC dispatcher for [`BlitzService`].
//!
//! Supports both MCP `2026-07-28` (`server/discover`, stateless per-request
//! version metadata / `MCP-Protocol-Version` header) and legacy sessions
//! (`2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`) with `initialize`,
//! `notifications/initialized`, `ping`, `tools/list`, `tools/call`,
//! `resources/list`, and `resources/read`.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use blitz_core::dispatch::Grant;
use blitz_core::ingress::{Raw, parse as parse_raw_json};
use serde_json::{Map, Value, json};

use crate::BlitzService;
use crate::validate::raw_to_json;

pub const MCP_LATEST: &str = "2026-07-28";
pub const MCP_LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const META_PROTOCOL_KEY: &str = "io.modelcontextprotocol/protocolVersion";

/// Outcome of handling one JSON-RPC message over HTTP or stdio.
#[derive(Debug, Clone)]
pub struct JsonRpcReply {
    /// Suggested HTTP status code (`200`, `202` for notifications, `400`, `404`).
    pub http_status: u16,
    /// `None` for accepted JSON-RPC notifications (`202 Accepted`).
    pub body: Option<Value>,
}

const MAX_RPC_ID_BYTES: usize = 256;

fn valid_id(id: &Value) -> bool {
    match id {
        Value::String(s) => s.len() <= MAX_RPC_ID_BYTES,
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => false,
    }
}

fn rpc_error(id: Option<&Value>, code: i64, message: &str, http_status: u16) -> JsonRpcReply {
    let safe_id = match id {
        Some(v) if valid_id(v) => v.clone(),
        _ => Value::Null,
    };
    JsonRpcReply {
        http_status,
        body: Some(json!({
            "jsonrpc": "2.0",
            "id": safe_id,
            "error": {
                "code": code,
                "message": message,
            }
        })),
    }
}

fn rpc_ok(id: &Value, result: Value) -> JsonRpcReply {
    JsonRpcReply {
        http_status: 200,
        body: Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        })),
    }
}

fn negotiate_version(requested: Option<&str>) -> &'static str {
    if let Some(req) = requested {
        if req == MCP_LATEST {
            return MCP_LATEST;
        }
        if let Some(&v) = MCP_LEGACY.iter().find(|&&v| v == req) {
            return v;
        }
    }
    MCP_LEGACY[0]
}

fn rpc_parse_error(code: &str) -> JsonRpcReply {
    JsonRpcReply {
        http_status: 400,
        body: Some(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": {
                "code": -32700,
                "message": "Invalid JSON-RPC payload",
                "data": { "code": code },
            }
        })),
    }
}

fn tool_call_reply(id_val: &Value, payload: Value) -> JsonRpcReply {
    let is_error = payload.get("error").is_some()
        || matches!(
            payload.get("outcome").and_then(Value::as_str),
            Some("rejected" | "unknown")
        );
    let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
    let mut result = json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error,
    });
    // MCP 2025-11-25 requires structuredContent to be a JSON object when present.
    if payload.is_object() {
        result["structuredContent"] = payload;
    }
    rpc_ok(id_val, result)
}

/// Dispatch one raw wire JSON-RPC 2.0 MCP message against `service` under
/// `grant`.
///
/// Validates bounded raw bytes through `blitz_core::ingress::parse` *before*
/// JSON decoding so duplicate keys, lone UTF-16 surrogates, raw numeric
/// literals (`-0`, `1.0`, out-of-range integers), excessive depth, and byte
/// size limits are preserved verbatim into tool dispatch.
pub fn handle_jsonrpc_bytes(
    service: &BlitzService,
    grant: &Grant,
    raw_bytes: &[u8],
    protocol_header: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> JsonRpcReply {
    let raw = match parse_raw_json(raw_bytes) {
        Ok(v) => v,
        Err(e) => return rpc_parse_error(e.code),
    };
    let Raw::Obj(ref root_map) = raw else {
        return rpc_error(None, -32600, "Expected JSON-RPC request object", 400);
    };

    // Preserve raw `params.arguments` for `tools/call` before decoding protocol
    // envelope fields so numeric literals and strict ingress checks survive.
    let raw_tool_args: Option<Option<BTreeMap<String, Raw>>> = if matches!(root_map.get("method"), Some(Raw::Str(m)) if m == "tools/call")
    {
        match root_map.get("params") {
            Some(Raw::Obj(params)) => match params.get("arguments") {
                None | Some(Raw::Null) => Some(Some(BTreeMap::new())),
                Some(Raw::Obj(args)) => Some(Some(args.clone())),
                Some(_) => Some(None),
            },
            _ => None,
        }
    } else {
        None
    };

    let decoded = match raw_to_json(&raw) {
        Ok(v) => v,
        Err(code) => return rpc_parse_error(code),
    };
    handle_jsonrpc_inner(
        service,
        grant,
        &decoded,
        raw_tool_args,
        protocol_header,
        cancel,
    )
}

/// Dispatch one decoded JSON-RPC 2.0 MCP message against `service` under `grant`.
///
/// Prefer [`handle_jsonrpc_bytes`] on network/stdio boundaries so strict
/// raw-byte ingress checks run before `serde_json` decodes the message.
pub fn handle_jsonrpc(
    service: &BlitzService,
    grant: &Grant,
    message: &Value,
    protocol_header: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> JsonRpcReply {
    handle_jsonrpc_inner(service, grant, message, None, protocol_header, cancel)
}

fn handle_jsonrpc_inner(
    service: &BlitzService,
    grant: &Grant,
    message: &Value,
    raw_tool_args: Option<Option<BTreeMap<String, Raw>>>,
    protocol_header: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> JsonRpcReply {
    let Some(map) = message.as_object() else {
        return rpc_error(None, -32600, "Expected JSON-RPC request object", 400);
    };
    if map.get("jsonrpc") != Some(&json!("2.0")) {
        return rpc_error(map.get("id"), -32600, "Expected jsonrpc 2.0 envelope", 400);
    }
    let Some(method) = map.get("method").and_then(Value::as_str) else {
        return rpc_error(map.get("id"), -32600, "Missing method", 400);
    };
    let id = map.get("id");
    if let Some(id_val) = id
        && !valid_id(id_val)
    {
        return rpc_error(None, -32600, "Invalid request id", 400);
    }
    let empty_obj = json!({});
    let params = map.get("params").unwrap_or(&empty_obj);
    if !params.is_object() {
        return rpc_error(id, -32602, "Expected object params", 400);
    }

    // Notification (no id)
    if id.is_none() {
        if !method.starts_with("notifications/") {
            return rpc_error(None, -32600, "Requests require an id", 400);
        }
        return JsonRpcReply {
            http_status: 202,
            body: None,
        };
    }
    let id_val = id.expect("checked Some above");

    // Validate optional per-request protocol version metadata if supplied.
    if let Some(meta) = params.get("_meta") {
        let Some(meta_obj) = meta.as_object() else {
            return rpc_error(Some(id_val), -32602, "Expected object _meta", 400);
        };
        if let Some(ver) = meta_obj.get(META_PROTOCOL_KEY) {
            let Some(v) = ver.as_str() else {
                return rpc_error(
                    Some(id_val),
                    -32602,
                    "Invalid protocolVersion metadata",
                    400,
                );
            };
            if v != MCP_LATEST && !MCP_LEGACY.contains(&v) {
                return rpc_error(
                    Some(id_val),
                    -32602,
                    "Unsupported MCP protocol version",
                    400,
                );
            }
        }
    }
    if let Some(hdr) = protocol_header
        && hdr != MCP_LATEST
        && !MCP_LEGACY.contains(&hdr)
    {
        return rpc_error(
            Some(id_val),
            -32602,
            "Unsupported MCP-Protocol-Version header",
            400,
        );
    }

    let manifest = service.manifest();
    let has_resources = !service.resources_json().is_empty();
    let capabilities = if has_resources {
        json!({"tools": {"listChanged": false}, "resources": {"listChanged": false}})
    } else {
        json!({"tools": {"listChanged": false}})
    };
    let server_info = json!({
        "name": manifest.server,
        "version": manifest.server_revision,
    });

    match method {
        "ping" => rpc_ok(id_val, json!({})),
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str);
            let mut result = json!({
                "protocolVersion": negotiate_version(requested),
                "capabilities": capabilities,
                "serverInfo": server_info,
            });
            if let Some(inst) = service.instructions() {
                result["instructions"] = json!(inst);
            }
            rpc_ok(id_val, result)
        }
        "server/discover" => {
            let mut supported = vec![MCP_LATEST];
            supported.extend_from_slice(MCP_LEGACY);
            let mut result = json!({
                "protocolVersions": supported,
                "capabilities": capabilities,
                "serverInfo": server_info,
                "tools": service.tools_json_for_grant(grant),
                "ttlMs": 300_000,
                "cacheScope": "private",
            });
            if has_resources {
                result["resources"] = json!(service.resources_json());
            }
            if let Some(inst) = service.instructions() {
                result["instructions"] = json!(inst);
            }
            rpc_ok(id_val, result)
        }
        "tools/list" => {
            if params.get("cursor").is_some_and(|c| !c.is_null()) {
                return rpc_error(Some(id_val), -32602, "Unknown tool cursor", 400);
            }
            rpc_ok(
                id_val,
                json!({
                    "tools": service.tools_json_for_grant(grant),
                    "ttlMs": 300_000,
                    "cacheScope": "private",
                }),
            )
        }
        "resources/list" => {
            if params.get("cursor").is_some_and(|c| !c.is_null()) {
                return rpc_error(Some(id_val), -32602, "Unknown resource cursor", 400);
            }
            rpc_ok(id_val, json!({ "resources": service.resources_json() }))
        }
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return rpc_error(Some(id_val), -32602, "Expected resource uri", 400);
            };
            match service.read_resource_with_grant(grant, uri) {
                Some(content) => rpc_ok(id_val, content),
                None => rpc_error(Some(id_val), -32602, "Unknown resource", 400),
            }
        }
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return rpc_error(Some(id_val), -32602, "Expected tool name", 400);
            };
            let call_res = if let Some(raw_opt) = raw_tool_args {
                let Some(raw_args) = raw_opt else {
                    return rpc_error(Some(id_val), -32602, "Expected object arguments", 400);
                };
                service.call_tool_raw_with_grant(grant, name, &raw_args, cancel)
            } else {
                let args: Map<String, Value> = match params.get("arguments") {
                    None | Some(Value::Null) => Map::new(),
                    Some(Value::Object(m)) => m.clone(),
                    Some(_) => {
                        return rpc_error(Some(id_val), -32602, "Expected object arguments", 400);
                    }
                };
                service.call_tool_with_grant(grant, name, &args, cancel)
            };
            match call_res {
                Ok(payload) => tool_call_reply(id_val, payload),
                Err("unknown_tool") => rpc_error(Some(id_val), -32602, "Unknown tool", 400),
                Err(other) => rpc_error(Some(id_val), -32602, other, 400),
            }
        }
        _ => rpc_error(Some(id_val), -32601, "Unsupported MCP method", 404),
    }
}
