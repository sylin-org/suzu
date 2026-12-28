//! Line-delimited JSON-RPC for the two local Suzu tools.

use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

#[derive(Debug, PartialEq)]
pub enum ToolCall<'a> {
    Command(&'a str),
    State,
}

pub fn run_stdio(send: impl FnMut(ToolCall<'_>) -> Result<String, String>) -> io::Result<()> {
    serve(io::stdin().lock(), io::stdout().lock(), send)
}

fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    mut send: impl FnMut(ToolCall<'_>) -> Result<String, String>,
) -> io::Result<()> {
    const LIMIT: u64 = 2 * 1024 * 1024;
    loop {
        let mut line = Vec::new();
        if input
            .by_ref()
            .take(LIMIT + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() as u64 > LIMIT {
            if line.last() != Some(&b'\n') {
                input.skip_until(b'\n')?;
            }
            writeln!(
                output,
                "{}",
                error(&Value::Null, -32600, "Request too large")
            )?;
            output.flush()?;
            continue;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let response = match serde_json::from_slice::<Value>(&line) {
            Ok(req) => reply(&req, &mut send),
            Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn reply(
    req: &Value,
    send: &mut impl FnMut(ToolCall<'_>) -> Result<String, String>,
) -> Option<Value> {
    if req["jsonrpc"] != "2.0"
        || !req["method"].is_string()
        || !matches!(req["id"], Value::Number(_) | Value::String(_) | Value::Null)
    {
        return Some(error(&Value::Null, -32600, "Invalid Request"));
    }
    // Notifications have no id. Never run a tool for a notification.
    let id = req.get("id")?;
    let invalid = || Some(error(id, -32602, "Invalid params"));
    if req.get("params").is_some_and(|p| !p.is_object()) {
        return invalid();
    }
    let result = match req["method"].as_str()? {
        "initialize" => json!({
            "protocolVersion":"2024-11-05","capabilities":{"tools":{}},
            "serverInfo":{"name":"suzu","version":env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools":[
            {"name":"suzu_cmd","description":"Send newline-delimited Suzu commands (info|ok|warn|error <key> [text], progress <id> [<0..100>%|wait|done|fail|clear] [label], renew <id>, badge <lock|alert|bell|sync|eye|bolt|heart|wrench> [off], badge clear, set <key> <value>, del <key>, quiet on|off).",
             "inputSchema":{"type":"object","properties":{"lines":{"type":"string","minLength":1}},"required":["lines"],"additionalProperties":false}},
            {"name":"suzu_state","description":"Read the current local display state as JSON.",
             "inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true}}
        ]}),
        "tools/call" => {
            let params = &req["params"];
            let args = params.get("arguments");
            let call = match params["name"].as_str() {
                Some("suzu_state")
                    if args.is_none_or(|a| a.as_object().is_some_and(|v| v.is_empty())) =>
                {
                    ToolCall::State
                }
                Some("suzu_cmd") => {
                    let Some(lines) = args
                        .and_then(Value::as_object)
                        .filter(|a| a.len() == 1)
                        .and_then(|a| a.get("lines"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    else {
                        return invalid();
                    };
                    ToolCall::Command(lines)
                }
                _ => return invalid(),
            };
            let (text, failed) = match send(call) {
                Ok(text) => (text, false),
                Err(text) => (text, true),
            };
            json!({"content":[{"type":"text","text":text}],"isError":failed})
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_recovers_preserves_ids_and_does_not_run_notifications() {
        let input = r#"{
{"jsonrpc":"2.0","id":0}
{"jsonrpc":"2.0","id":"init","method":"initialize"}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"suzu_cmd","arguments":{"lines":"quiet on"}}}
{"jsonrpc":"2.0","id":1,"method":"ping"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"missing"}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"other"}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"suzu_cmd","arguments":{}}}
{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"suzu_state","arguments":{"lines":"bad"}}}
{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"suzu_state"}}
{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"suzu_cmd","arguments":{"lines":"progress a\nrenew a"}}}
"#;
        let mut buf = vec![];
        let mut calls = 0;
        serve(input.as_bytes(), &mut buf, |call| {
            calls += 1;
            match call {
                ToolCall::State => Ok("{}".into()),
                ToolCall::Command(lines) => {
                    assert_eq!(lines, "progress a\nrenew a");
                    Err("offline".into())
                }
            }
        })
        .unwrap();
        let out: Vec<Value> = serde_json::Deserializer::from_slice(&buf)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(out.len(), 11);
        assert_eq!(out[0]["error"]["code"], -32700);
        assert!(out[0]["id"].is_null());
        assert_eq!(out[1]["error"]["code"], -32600);
        assert_eq!(out[2]["id"], "init");
        assert_eq!(out[3]["result"], json!({}));
        assert!(
            out[4]["result"]["tools"][0]["description"]
                .as_str()
                .unwrap()
                .contains("renew <id>")
        );
        assert_eq!(out[4]["result"]["tools"][1]["name"], "suzu_state");
        assert_eq!(out[5]["error"]["code"], -32601);
        for response in &out[6..9] {
            assert_eq!(response["error"]["code"], -32602);
        }
        assert_eq!(out[9]["result"]["content"][0]["text"], "{}");
        assert_eq!(out[10]["result"]["isError"], true);
    }
    #[test]
    fn oversized_record_does_not_swallow_next_rpc() {
        let mut bytes = vec![b'x'; 2 * 1024 * 1024 + 25];
        bytes.extend_from_slice(b"\n{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/list\"}\n");
        let mut output = Vec::new();
        serve(bytes.as_slice(), &mut output, |_| panic!()).unwrap();
        let s = String::from_utf8(output).unwrap();
        assert_eq!(s.lines().count(), 2);
        assert!(s.contains("Request too large") && s.contains("\"id\":9"));
    }
}
