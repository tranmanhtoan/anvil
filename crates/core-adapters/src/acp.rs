//! Tier 2: ACP (Agent Client Protocol) over stdio, JSON-RPC 2.0 NDJSON.
//!
//! Every client-side request from the agent (`fs/*`, `session/request_permission`) is checked
//! against the sandbox path policy and routed through `Broker::authorize`.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anvil_broker::{Broker, ToolCategory, ToolRequest, Verdict};
use anvil_protocol::{AdapterManifest, AutonomyTier, EventKind};
use anvil_sandbox::SandboxPolicy;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

use crate::{AdapterError, AdapterResult, EmittedEvent, EngineAdapter, TurnInput, TurnOutput};

const TURN_TIMEOUT: Duration = Duration::from_secs(600);

pub struct AcpAdapter {
    manifest: AdapterManifest,
    broker: Arc<Broker>,
}

impl AcpAdapter {
    pub fn new(manifest: AdapterManifest, broker: Arc<Broker>) -> Self {
        Self { manifest, broker }
    }
}

/// Maps an ACP tool `kind` to the broker's category. Unknown kinds are treated as shell builds
/// so they never run unsupervised at `low`.
fn category_for(kind: &str) -> ToolCategory {
    match kind {
        "read" | "search" | "think" => ToolCategory::FsRead,
        "edit" | "delete" | "move" => ToolCategory::FsWrite,
        "fetch" => ToolCategory::Network,
        _ => ToolCategory::ShellBuild,
    }
}

struct Peer {
    stdin: ChildStdin,
    lines: tokio::io::Lines<BufReader<ChildStdout>>,
    next_id: u64,
    events: Vec<EmittedEvent>,
    broker: Arc<Broker>,
    policy: SandboxPolicy,
    session_id: String,
    tier: AutonomyTier,
}

impl Peer {
    async fn send(&mut self, v: Value) -> AdapterResult<()> {
        self.stdin.write_all(format!("{v}\n").as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    /// Sends a request and pumps incoming traffic until its response arrives.
    async fn call(&mut self, method: &str, params: Value) -> AdapterResult<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        loop {
            let line = self
                .lines
                .next_line()
                .await?
                .ok_or_else(|| AdapterError::Execution(format!("agent exited during '{method}'")))?;
            // Strict framing: anything that is not a JSON object is ignored, not interpreted.
            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
            match (msg.get("id"), msg["method"].as_str()) {
                (Some(rid), Some(m)) => {
                    let result = self.handle_request(m, &msg["params"]).await;
                    let reply = match result {
                        Ok(r) => json!({ "jsonrpc": "2.0", "id": rid, "result": r }),
                        Err((code, message)) => {
                            json!({ "jsonrpc": "2.0", "id": rid, "error": { "code": code, "message": message } })
                        }
                    };
                    self.send(reply).await?;
                }
                (None, Some(m)) => self.handle_notification(m, &msg["params"]),
                (Some(rid), None) if *rid == json!(id) => {
                    if let Some(e) = msg.get("error") {
                        return Err(AdapterError::Execution(format!("'{method}' failed: {e}")));
                    }
                    return Ok(msg["result"].clone());
                }
                _ => {}
            }
        }
    }

    fn handle_notification(&mut self, method: &str, params: &Value) {
        if method != "session/update" {
            return;
        }
        let u = &params["update"];
        let text = u["content"]["text"].as_str().unwrap_or("");
        match u["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if let Some(last) = self.events.last_mut().filter(|e| {
                    e.kind == EventKind::TextDelta && e.payload.get("thinking").is_none()
                }) {
                    let joined = format!("{}{}", last.payload["text"].as_str().unwrap_or(""), text);
                    last.payload = json!({ "text": joined });
                } else {
                    self.events.push(EmittedEvent { kind: EventKind::TextDelta, payload: json!({ "text": text }) });
                }
            }
            Some("agent_thought_chunk") => self.events.push(EmittedEvent {
                kind: EventKind::TextDelta,
                payload: json!({ "text": text, "thinking": true }),
            }),
            Some("tool_call") => self.events.push(EmittedEvent {
                kind: EventKind::ToolCall,
                payload: json!({ "tool": u["title"], "id": u["toolCallId"], "kind": u["kind"] }),
            }),
            Some("tool_call_update") if matches!(u["status"].as_str(), Some("completed" | "failed")) => {
                self.events.push(EmittedEvent {
                    kind: EventKind::ToolResult,
                    payload: json!({ "id": u["toolCallId"], "ok": u["status"] == "completed" }),
                })
            }
            _ => {}
        }
    }

    async fn authorize(&self, tool: &str, cat: ToolCategory, subject: &str) -> Result<(), (i64, String)> {
        let req = ToolRequest {
            session_id: self.session_id.clone(),
            tier: self.tier,
            tool_name: tool.to_string(),
            category: cat,
            subject: subject.to_string(),
            cwd: self.policy.worktree_root.clone(),
            hook_depth: 0,
        };
        match self.broker.authorize(&req).await {
            Ok(Verdict::Allowed { .. }) => Ok(()),
            Ok(Verdict::Denied { reason }) => Err((-32000, format!("denied: {reason}"))),
            Err(e) => Err((-32603, e.to_string())),
        }
    }

    async fn handle_request(&mut self, method: &str, p: &Value) -> Result<Value, (i64, String)> {
        let path = || p["path"].as_str().map(Path::new).ok_or((-32602, "missing 'path'".to_string()));
        match method {
            "fs/read_text_file" => {
                let target = self.policy.check_read(path()?).map_err(|e| (-32000, e.to_string()))?;
                self.authorize("fs/read_text_file", ToolCategory::FsRead, &target.to_string_lossy()).await?;
                let content = tokio::fs::read_to_string(&target).await.map_err(|e| (-32000, e.to_string()))?;
                Ok(json!({ "content": content }))
            }
            "fs/write_text_file" => {
                let target = self.policy.check_write(path()?).map_err(|e| (-32000, e.to_string()))?;
                self.authorize("fs/write_text_file", ToolCategory::FsWrite, &target.to_string_lossy()).await?;
                let content = p["content"].as_str().ok_or((-32602, "missing 'content'".to_string()))?;
                if let Some(dir) = target.parent() {
                    tokio::fs::create_dir_all(dir).await.map_err(|e| (-32000, e.to_string()))?;
                }
                tokio::fs::write(&target, content).await.map_err(|e| (-32000, e.to_string()))?;
                self.events.push(EmittedEvent {
                    kind: EventKind::ToolCall,
                    payload: json!({ "tool": "write_file", "path": target.to_string_lossy(), "bytes": content.len() }),
                });
                Ok(Value::Null)
            }
            "session/request_permission" => {
                let tc = &p["toolCall"];
                let cat = category_for(tc["kind"].as_str().unwrap_or(""));
                let title = tc["title"].as_str().unwrap_or("tool call");
                let allowed = self.authorize(title, cat, title).await.is_ok();
                let opts = p["options"].as_array().cloned().unwrap_or_default();
                let wanted = if allowed { "allow_" } else { "reject_" };
                let pick = opts.iter().find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with(wanted)));
                Ok(match pick {
                    Some(o) => json!({ "outcome": { "outcome": "selected", "optionId": o["optionId"] } }),
                    None => json!({ "outcome": { "outcome": "cancelled" } }),
                })
            }
            other => Err((-32601, format!("method not supported: {other}"))),
        }
    }
}

#[async_trait]
impl EngineAdapter for AcpAdapter {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    async fn run_turn(&self, input: TurnInput) -> AdapterResult<TurnOutput> {
        let bin = self
            .manifest
            .binary
            .as_ref()
            .ok_or_else(|| AdapterError::Execution("manifest has no [binary]".into()))?;
        let policy = SandboxPolicy::new(PathBuf::from(&input.worktree_path));
        let mut child = crate::spawn_external(bin, policy.clone())?;
        let mut peer = Peer {
            stdin: child.child.stdin.take().expect("piped stdin"),
            lines: BufReader::new(child.child.stdout.take().expect("piped stdout")).lines(),
            next_id: 1,
            events: Vec::new(),
            broker: self.broker.clone(),
            policy,
            session_id: input.session_id.clone(),
            tier: input.autonomy_tier,
        };
        let cwd = input.worktree_path.to_string_lossy().into_owned();
        let turn = async {
            peer.call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": { "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": false }
                }),
            )
            .await?;
            let s = peer.call("session/new", json!({ "cwd": cwd, "mcpServers": [] })).await?;
            let sid = s["sessionId"]
                .as_str()
                .ok_or_else(|| AdapterError::Execution("session/new returned no sessionId".into()))?
                .to_string();
            // ponytail: one agent process per turn, so the agent keeps no memory between turns.
            // Keep the process (or use session/load) when multi-turn context matters.
            peer.call(
                "session/prompt",
                json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": input.prompt }] }),
            )
            .await
        };
        let res = tokio::time::timeout(TURN_TIMEOUT, turn).await;
        child.kill_tree();
        match res {
            Err(_) => Err(AdapterError::Execution("ACP turn timed out".into())),
            Ok(Err(e)) => Err(e),
            Ok(Ok(_stop)) => Ok(TurnOutput { events: peer.events, cost_usd: 0.0 }),
        }
    }
}
