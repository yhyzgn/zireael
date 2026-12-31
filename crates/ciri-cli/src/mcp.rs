use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use ciri_transport::{HbbsClient, RelayConfig};
use serde_json::{json, Value};

use crate::policy_cmd::{default_policy_path, load_or_init_policy, now_epoch_ms, policy_status_json};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Runs a pure-Rust JSON-RPC 2.0 Model Context Protocol (`stdio`) server for Zireael.
/// Exposes audited, fail-closed host policy and fleet management tools without ever leaking
/// private keys, relay secrets, or stored device passwords.
pub async fn run_mcp_stdio(policy_override: Option<PathBuf>) -> Result<()> {
    let policy_path = policy_override.unwrap_or_else(default_policy_path);
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if line_tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    while let Some(line) = line_rx.recv().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {err}") }
                });
                write_json_line(&err_resp)?;
                continue;
            }
        };

        if let Some(resp) = handle_mcp_request(&req, &policy_path).await {
            write_json_line(&resp)?;
        }
    }
    Ok(())
}

fn write_json_line(val: &Value) -> Result<()> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, val)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

pub async fn handle_mcp_request(req: &Value, policy_path: &Path) -> Option<Value> {
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let id = req.get("id").cloned();

    // JSON-RPC notifications have no `id` and expect no response.
    if id.is_none() || method == "notifications/initialized" {
        return None;
    }
    let id = id.unwrap_or(Value::Null);

    match method {
        "initialize" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "zireael-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        })),
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": tool_definitions()
            }
        })),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (is_error, content_text) = dispatch_tool(name, &args, policy_path).await;
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "isError": is_error,
                    "content": [
                        {
                            "type": "text",
                            "text": content_text
                        }
                    ]
                }
            }))
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("method not found: {other}")
            }
        })),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "zireael_policy_status",
            "description": "Read-only inspection of the local Zireael host access policy, global pause state, and active grants.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "zireael_policy_pause",
            "description": "Immediately enable global pause (fail-closed kill switch) so no remote sessions can connect or continue.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "zireael_policy_resume",
            "description": "Clear global pause so authorized Zireael sessions can connect again.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "zireael_list_devices",
            "description": "List saved Zireael devices from the local device book with all passwords and secrets redacted.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "zireael_probe_relay",
            "description": "Probe a self-hosted Zireael rendezvous and relay server for reachability and round-trip latency.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rendezvous_addr": { "type": "string", "description": "Rendezvous address host:port (e.g. 10.10.0.89:21116)" },
                    "relay_addr": { "type": "string", "description": "Relay address host:port (e.g. 10.10.0.89:21117)" },
                    "server_key": { "type": "string", "description": "Optional shared key if enabled on server" }
                },
                "required": ["rendezvous_addr", "relay_addr"],
                "additionalProperties": false
            }
        }
    ])
}

async fn dispatch_tool(name: &str, args: &Value, policy_path: &Path) -> (bool, String) {
    match name {
        "zireael_policy_status" => match load_or_init_policy(policy_path) {
            Ok(store) => (false, policy_status_json(policy_path, &store).to_string()),
            Err(err) => (true, format!("failed to load policy: {err}")),
        },
        "zireael_policy_pause" => match load_or_init_policy(policy_path) {
            Ok(mut store) => {
                store.pause_all(now_epoch_ms());
                match store.save_atomic(policy_path) {
                    Ok(()) => (false, policy_status_json(policy_path, &store).to_string()),
                    Err(err) => (true, format!("failed to persist pause: {err}")),
                }
            }
            Err(err) => (true, format!("failed to load policy: {err}")),
        },
        "zireael_policy_resume" => match load_or_init_policy(policy_path) {
            Ok(mut store) => {
                store.resume_all(now_epoch_ms());
                match store.save_atomic(policy_path) {
                    Ok(()) => (false, policy_status_json(policy_path, &store).to_string()),
                    Err(err) => (true, format!("failed to persist resume: {err}")),
                }
            }
            Err(err) => (true, format!("failed to load policy: {err}")),
        },
        "zireael_list_devices" => {
            let devices_path = policy_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("devices.json");
            if !devices_path.exists() {
                return (false, json!({ "devices": [] }).to_string());
            }
            match std::fs::read_to_string(&devices_path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            {
                Some(Value::Array(items)) => {
                    let sanitized: Vec<Value> = items
                        .into_iter()
                        .map(|item| {
                            json!({
                                "name": item.get("name").and_then(Value::as_str).unwrap_or(""),
                                "peer_id": item.get("peer_id").and_then(Value::as_str).unwrap_or(""),
                                "favorite": item.get("favorite").and_then(Value::as_bool).unwrap_or(false),
                                "last_connected_ms": item.get("last_connected_ms").and_then(Value::as_u64).unwrap_or(0),
                            })
                        })
                        .collect();
                    (false, json!({ "devices": sanitized }).to_string())
                }
                _ => (true, "failed to parse devices.json".into()),
            }
        }
        "zireael_probe_relay" => {
            let rendezvous_addr = args
                .get("rendezvous_addr")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let relay_addr = args
                .get("relay_addr")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let server_key = args
                .get("server_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if rendezvous_addr.is_empty() || relay_addr.is_empty() {
                return (true, "rendezvous_addr and relay_addr are required".into());
            }
            let client = HbbsClient::new(RelayConfig {
                rendezvous_addr,
                relay_addr,
                server_public_key: server_key,
                timeout: Duration::from_secs(6),
            });
            match client.run_live_check().await {
                Ok(report) => (
                    false,
                    json!({
                        "device_id": report.device_id,
                        "register_peer_ms": report.register_peer_ms,
                        "online_check_ms": report.online_check_ms,
                        "reported_online": report.reported_online,
                        "relay_roundtrip_ms": report.relay_roundtrip_ms,
                        "relay_bytes_verified": report.relay_bytes_verified,
                    })
                    .to_string(),
                ),
                Err(err) => (true, format!("relay probe failed: {err}")),
            }
        }
        other => (true, format!("unknown tool: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mcp_handles_initialize_list_and_policy_pause_roundtrip() {
        let dir = std::env::temp_dir().join(format!("zireael-mcp-test-{}", now_epoch_ms()));
        let _ = std::fs::create_dir_all(&dir);
        let policy_path = dir.join("access-policy.json");

        let init = handle_mcp_request(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            &policy_path,
        )
        .await
        .expect("init response");
        assert_eq!(init["result"]["serverInfo"]["name"], "zireael-mcp");

        let list = handle_mcp_request(
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            &policy_path,
        )
        .await
        .expect("list response");
        let tools = list["result"]["tools"].as_array().expect("tools array");
        assert!(tools.len() >= 5);

        let pause = handle_mcp_request(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "zireael_policy_pause", "arguments": {} }
            }),
            &policy_path,
        )
        .await
        .expect("pause response");
        assert_eq!(pause["result"]["isError"], false);
        let body: Value = serde_json::from_str(
            pause["result"]["content"][0]["text"]
                .as_str()
                .expect("text"),
        )
        .expect("json body");
        assert_eq!(body["global_paused"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
