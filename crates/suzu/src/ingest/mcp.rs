//! Minimal stdio JSON-RPC 2.0 MCP server exposing one tool: `suzu_cmd(lines)`.
//! Forwards commands straight to the local loopback `/api/v1/cmd` endpoint.

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

pub fn run_stdio<F>(mut send_cmd: F) -> io::Result<()>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = req.get("id").cloned() else {
            // Notification (e.g. notifications/initialized) — no reply.
            continue;
        };
        let method = req
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();

        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "suzu",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [{
                        "name": "suzu_cmd",
                        "description": "Send one or more newline-delimited Suzu commands (info|ok|warn|error <key> [text], progress <id> [<0..100>%|wait|done|fail|clear] [label], badge <lock|alert|bell|sync|eye|bolt|heart|wrench> [off|ttl=<secs>], badge clear, set <key> <value>, del <key>, quiet on|off).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "lines": {
                                    "type": "string",
                                    "description": "Newline-delimited Suzu command lines"
                                }
                            },
                            "required": ["lines"]
                        }
                    }]
                }
            }),
            "tools/call" => {
                let name = req
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let lines = req
                    .pointer("/params/arguments/lines")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if name != "suzu_cmd" {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": format!("unknown tool '{name}'") }
                    })
                } else {
                    match send_cmd(lines) {
                        Ok(reply) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": reply }],
                                "isError": false
                            }
                        }),
                        Err(err) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": err }],
                                "isError": true
                            }
                        }),
                    }
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            }),
        };

        writeln!(stdout, "{response}")?;
        stdout.flush()?;
    }

    Ok(())
}
