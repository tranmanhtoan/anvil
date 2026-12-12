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

/// Anvil appends a note after the user's words; tests script the fake agent with the words only.
const NOTE_MARK: &str = "\n\n[Anvil:";

fn user_words(raw: &str) -> String {
    raw.split(NOTE_MARK).next().unwrap_or(raw).to_string()
}

fn chunk(text: &str) {
    out(
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1",
        "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}}),
    );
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
                let raw = m["params"]["prompt"][0]["text"].as_str().unwrap_or("");
                let text = user_words(raw);
                let has_note = raw.contains(NOTE_MARK);
                if let Some(rest) = text.strip_prefix("write:") {
                    let (path, content) = rest.split_once(':').unwrap_or((rest, ""));
                    let r = ask(
                        100,
                        "fs/write_text_file",
                        json!({"sessionId":"s1","path":path,"content":content}),
                    );
                    chunk(&if r.get("error").is_some() {
                        format!(
                            "write failed: {}",
                            r["error"]["message"].as_str().unwrap_or("")
                        )
                    } else {
                        "write ok".into()
                    });
                } else if text == "note?" {
                    chunk(if has_note { "note:yes" } else { "note:no" });
                } else if text == "perm" {
                    let r = ask(
                        101,
                        "session/request_permission",
                        json!({"sessionId":"s1",
                        "toolCall":{"toolCallId":"c1","title":"cargo build","kind":"execute"},
                        "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},
                                   {"optionId":"no","name":"Reject","kind":"reject_once"}]}),
                    );
                    chunk(&format!(
                        "permission:{}",
                        r["result"]["outcome"]["optionId"]
                            .as_str()
                            .unwrap_or("none")
                    ));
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
    out(
        json!({"type":"assistant","message":{"content":[{"type":"text","text":"hello from claude"},
        {"type":"tool_use","id":"t1","name":"Edit","input":{}}]}}),
    );
    out(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1"}]}}));
    out(
        json!({"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.5,"result":"done"}),
    );
}

/// Codex app-server stand-in: no `"jsonrpc"` field, `initialized` must precede other calls.
fn codex() {
    let note = |method: &str, params: Value| out(json!({ "method": method, "params": params }));
    let item = |phase: &str, item: Value| {
        note(
            phase,
            json!({ "threadId": "thr_1", "turnId": "turn_1", "item": item }),
        )
    };
    let decide = |method: &str, item_id: &str, extra: Value| -> String {
        let mut params = json!({ "threadId": "thr_1", "turnId": "turn_1", "itemId": item_id });
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        out(json!({ "id": 900, "method": method, "params": params }));
        read()
            .and_then(|r| r["result"]["decision"].as_str().map(String::from))
            .unwrap_or_else(|| "none".into())
    };
    let agent = |text: String| {
        note(
            "item/agentMessage/delta",
            json!({ "itemId": "m1", "delta": text }),
        );
        item(
            "item/completed",
            json!({ "type": "agentMessage", "id": "m1", "text": text }),
        );
    };
    let mut initialized = false;
    while let Some(m) = read() {
        let id = m["id"].clone();
        let reply = |r: Value| out(json!({ "id": id.clone(), "result": r }));
        if m.get("jsonrpc").is_some() {
            out(
                json!({ "id": id, "error": { "code": -32600, "message": "unexpected jsonrpc field" } }),
            );
            continue;
        }
        match m["method"].as_str() {
            Some("initialize") => reply(json!({ "userAgent": "fake-codex" })),
            Some("initialized") => initialized = true,
            Some(_) if !initialized => {
                out(json!({ "id": id, "error": { "code": -32002, "message": "Not initialized" } }))
            }
            Some("thread/start") => {
                reply(json!({ "thread": { "id": "thr_1" } }));
                note("thread/started", json!({ "thread": { "id": "thr_1" } }));
            }
            Some("turn/start") => {
                let p = &m["params"];
                let raw = p["input"][0]["text"].as_str().unwrap_or("");
                let text = user_words(raw);
                let has_note = raw.contains(NOTE_MARK);
                reply(
                    json!({ "turn": { "id": "turn_1", "status": "inProgress", "items": [], "error": null } }),
                );
                let mut status = json!({ "id": "turn_1", "status": "completed", "error": null });
                if text == "cmd" {
                    let cmd =
                        json!({ "type": "commandExecution", "id": "i1", "command": "cargo build" });
                    item("item/started", cmd.clone());
                    let d = decide(
                        "item/commandExecution/requestApproval",
                        "i1",
                        json!({ "command": "cargo build" }),
                    );
                    let mut done = cmd;
                    done["status"] = json!(if d == "accept" {
                        "completed"
                    } else {
                        "declined"
                    });
                    item("item/completed", done);
                    agent(format!("cmd:{d}"));
                } else if let Some(path) = text.strip_prefix("write:") {
                    let fc = json!({ "type": "fileChange", "id": "i2", "changes": [{ "path": path, "kind": "add" }] });
                    item("item/started", fc.clone());
                    let d = decide("item/fileChange/requestApproval", "i2", json!({}));
                    if d == "accept" {
                        std::fs::write(path, "from codex").unwrap();
                    }
                    let mut done = fc;
                    done["status"] = json!(if d == "accept" {
                        "completed"
                    } else {
                        "declined"
                    });
                    item("item/completed", done);
                    agent(format!("file:{d}"));
                } else if text == "note?" {
                    agent(if has_note {
                        "note:yes".to_string()
                    } else {
                        "note:no".to_string()
                    });
                } else if text == "fail" {
                    status = json!({ "id": "turn_1", "status": "failed", "error": { "message": "boom" } });
                } else {
                    agent(format!("echo: {text}"));
                }
                // The sandbox policy the client asked for, echoed for assertions.
                agent(format!(
                    " sandbox={}",
                    p["sandboxPolicy"]["type"].as_str().unwrap_or("?")
                ));
                note(
                    "turn/completed",
                    json!({ "threadId": "thr_1", "turn": status }),
                );
            }
            _ => {}
        }
    }
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("acp") => acp(),
        Some("ndjson") => ndjson(),
        Some("codex") => codex(),
        _ => std::process::exit(64),
    }
}
