//! Scripted stand-in for external agent CLIs, used only by tests (no network, no API spend).
//! Usage: `anvil-fake-agent acp|ndjson`.
use std::io::{BufRead, Write};

use serde_json::{Value, json};

fn out(v: Value) {
    let mut o = std::io::stdout().lock();
    writeln!(o, "{v}").unwrap();
    o.flush().unwrap();
}

fn read() -> Option<Value> {
    let mut line = String::new();
    loop {
        line.clear();
        if std::io::stdin().lock().read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Ok(v) = serde_json::from_str(&line) {
            return Some(v);
        }
    }
}

fn chunk(text: &str) {
    out(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1",
        "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}}));
}

/// Sends a client request and waits for its response (ignoring nothing else: the test client
/// only answers, it never interleaves other traffic).
fn ask(id: u64, method: &str, params: Value) -> Value {
    out(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
    read().unwrap_or(Value::Null)
}

fn acp() {
    while let Some(m) = read() {
        let id = m["id"].clone();
        let reply = |r: Value| out(json!({"jsonrpc":"2.0","id":id.clone(),"result":r}));
        match m["method"].as_str() {
            Some("initialize") => reply(json!({"protocolVersion":1,"agentCapabilities":{}})),
            Some("session/new") => reply(json!({"sessionId":"s1"})),
            Some("session/prompt") => {
                let text = m["params"]["prompt"][0]["text"].as_str().unwrap_or("").to_string();
                if let Some(rest) = text.strip_prefix("write:") {
                    let (path, content) = rest.split_once(':').unwrap_or((rest, ""));
                    let r = ask(100, "fs/write_text_file", json!({"sessionId":"s1","path":path,"content":content}));
                    chunk(&if r.get("error").is_some() {
                        format!("write failed: {}", r["error"]["message"].as_str().unwrap_or(""))
                    } else {
                        "write ok".into()
                    });
                } else if text == "perm" {
                    let r = ask(101, "session/request_permission", json!({"sessionId":"s1",
                        "toolCall":{"toolCallId":"c1","title":"cargo build","kind":"execute"},
                        "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},
                                   {"optionId":"no","name":"Reject","kind":"reject_once"}]}));
                    chunk(&format!("permission:{}", r["result"]["outcome"]["optionId"].as_str().unwrap_or("none")));
                } else {
                    chunk("echo: ");
                    chunk(&text);
                }
                reply(json!({"stopReason":"end_turn"}));
            }
            _ => {}
        }
    }
}

fn ndjson() {
    let _ = read(); // the user message
    out(json!({"type":"system","subtype":"init","session_id":"c1"}));
    out(json!({"type":"assistant","message":{"content":[{"type":"text","text":"hello from claude"},
        {"type":"tool_use","id":"t1","name":"Edit","input":{}}]}}));
    out(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1"}]}}));
    out(json!({"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.5,"result":"done"}));
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("acp") => acp(),
        Some("ndjson") => ndjson(),
        _ => std::process::exit(64),
    }
}
