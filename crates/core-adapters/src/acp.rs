//! Tier 2: ACP (Agent Client Protocol) over stdio, JSON-RPC 2.0 NDJSON.
//!
//! Every client-side request from the agent (`fs/*`, `session/request_permission`) is checked
//! against the sandbox path policy and routed through `Broker::authorize`.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anvil_broker::{Broker, ToolCategory};
use anvil_protocol::{AdapterManifest, EventKind};
use anvil_sandbox::SandboxPolicy;
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::rpc::{Gate, Handler, Rpc, discard_stderr};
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

/// The category and a readable subject of a `session/request_permission`. ACP's `kind` is
/// optional and Kiro leaves it out; Kiro's own `_meta.kiro.consent` says what the tool wants
/// (`capability`) and on what (`resource`).
fn permission_request(p: &Value) -> (ToolCategory, String, Option<String>) {
    let tc = &p["toolCall"];
    let title = tc["title"].as_str().unwrap_or("tool call");
    let consent = &p["_meta"]["kiro"]["consent"];
    let cap = consent["capability"].as_str().unwrap_or("");
    let category = if cap.contains("write") {
        ToolCategory::FsWrite
    } else if cap.contains("read") {
        ToolCategory::FsRead
    } else if cap.contains("web") || cap.contains("network") || cap.contains("fetch") {
        ToolCategory::Network
    } else {
        category_for(tc["kind"].as_str().unwrap_or(""))
    };
    let resource = consent["resource"]
        .as_str()
        .or_else(|| tc["locations"][0]["path"].as_str());
    let subject = match resource {
        Some(r) if r != title => format!("{title}: {r}"),
        _ => title.to_string(),
    };
    (category, subject, resource.map(str::to_string))
}

struct Client {
    gate: Gate,
    events: Vec<EmittedEvent>,
    /// Files whose edit the user just approved through `session/request_permission`. The
    /// agent then performs the edit as an `fs/write_text_file` request; asking again for
    /// the same file would make one edit need two approvals. Consumed by that write.
    approved_writes: HashSet<PathBuf>,
}

#[async_trait]
impl Handler for Client {
    fn notification(&mut self, method: &str, params: &Value) {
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
                    self.events.push(EmittedEvent {
                        kind: EventKind::TextDelta,
                        payload: json!({ "text": text }),
                    });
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
            Some("tool_call_update")
                if matches!(u["status"].as_str(), Some("completed" | "failed")) =>
            {
                self.events.push(EmittedEvent {
                    kind: EventKind::ToolResult,
                    payload: json!({ "id": u["toolCallId"], "ok": u["status"] == "completed" }),
                })
            }
            _ => {}
        }
    }

    async fn request(&mut self, method: &str, p: &Value) -> Result<Value, (i64, String)> {
        let denied = |e: String| (-32000, e);
        let path = p["path"]
            .as_str()
            .map(Path::new)
            .ok_or((-32602, "missing 'path'".to_string()));
        match method {
            "fs/read_text_file" => {
                let target = self
                    .gate
                    .policy
                    .check_read(path?)
                    .map_err(|e| denied(e.to_string()))?;
                self.gate
                    .authorize(
                        "fs/read_text_file",
                        ToolCategory::FsRead,
                        &target.to_string_lossy(),
                    )
                    .await
                    .map_err(denied)?;
                let content = tokio::fs::read_to_string(&target)
                    .await
                    .map_err(|e| denied(e.to_string()))?;
                Ok(json!({ "content": content }))
            }
            "fs/write_text_file" => {
                let target = self
                    .gate
                    .policy
                    .check_write(path?)
                    .map_err(|e| denied(e.to_string()))?;
                if !self.approved_writes.remove(&target) {
                    self.gate
                        .authorize(
                            "fs/write_text_file",
                            ToolCategory::FsWrite,
                            &target.to_string_lossy(),
                        )
                        .await
                        .map_err(denied)?;
                }
                let content = p["content"]
                    .as_str()
                    .ok_or((-32602, "missing 'content'".to_string()))?;
                if let Some(dir) = target.parent() {
                    tokio::fs::create_dir_all(dir)
                        .await
                        .map_err(|e| denied(e.to_string()))?;
                }
                tokio::fs::write(&target, content)
                    .await
                    .map_err(|e| denied(e.to_string()))?;
                self.events.push(EmittedEvent {
                    kind: EventKind::ToolCall,
                    payload: json!({
                        "tool": "write_file",
                        "path": target.to_string_lossy(),
                        "bytes": content.len()
                    }),
                });
                Ok(Value::Null)
            }
            "session/request_permission" => {
                let title = p["toolCall"]["title"].as_str().unwrap_or("tool call");
                let (cat, subject, resource) = permission_request(p);
                let allowed = self.gate.authorize(title, cat, &subject).await.is_ok();
                if allowed
                    && cat == ToolCategory::FsWrite
                    && let Some(target) = resource
                        .as_deref()
                        .and_then(|r| self.gate.policy.check_write(Path::new(r)).ok())
                {
                    self.approved_writes.insert(target);
                }
                let opts = p["options"].as_array().cloned().unwrap_or_default();
                let wanted = if allowed { "allow_" } else { "reject_" };
                let pick = opts
                    .iter()
                    .find(|o| o["kind"].as_str().is_some_and(|k| k.starts_with(wanted)));
                Ok(match pick {
                    Some(o) => {
                        json!({ "outcome": { "outcome": "selected", "optionId": o["optionId"] } })
                    }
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
        discard_stderr(&mut child.child);
        let mut rpc = Rpc::new(
            child.child.stdin.take().expect("piped stdin"),
            child.child.stdout.take().expect("piped stdout"),
            true,
        );
        let mut h = Client {
            gate: Gate {
                broker: self.broker.clone(),
                policy,
                session_id: input.session_id.clone(),
                tier: input.autonomy_tier,
            },
            events: Vec::new(),
            approved_writes: HashSet::new(),
        };
        let cwd = input.worktree_path.to_string_lossy().into_owned();
        let turn = async {
            rpc.call(
                &mut h,
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": { "readTextFile": true, "writeTextFile": true },
                        "terminal": false
                    }
                }),
            )
            .await?;
            let s = rpc
                .call(
                    &mut h,
                    "session/new",
                    json!({ "cwd": cwd, "mcpServers": [] }),
                )
                .await?;
            let sid = s["sessionId"]
                .as_str()
                .ok_or_else(|| AdapterError::Execution("session/new returned no sessionId".into()))?
                .to_string();
            // ponytail: one agent process per turn, so the agent keeps no memory between turns.
            // Keep the process (or use session/load) when multi-turn context matters.
            rpc.call(
                &mut h,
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
            Ok(Ok(_stop)) => Ok(TurnOutput {
                events: h.events,
                cost_usd: 0.0,
                usage: Default::default(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kiro_consent_metadata_decides_category_and_subject() {
        let p = json!({
            "toolCall": { "title": "Replace in File" },
            "_meta": { "kiro": { "consent": { "capability": "fs_write", "resource": "hello.py" } } }
        });
        assert_eq!(
            permission_request(&p),
            (
                ToolCategory::FsWrite,
                "Replace in File: hello.py".to_string(),
                Some("hello.py".to_string())
            )
        );
    }

    #[test]
    fn falls_back_to_the_acp_kind_and_location() {
        let p = json!({ "toolCall": { "title": "Read", "kind": "read", "locations": [{ "path": "/w/a.rs" }] } });
        assert_eq!(
            permission_request(&p),
            (
                ToolCategory::FsRead,
                "Read: /w/a.rs".to_string(),
                Some("/w/a.rs".to_string())
            )
        );
        let unknown = json!({ "toolCall": { "title": "Mystery" } });
        assert_eq!(
            permission_request(&unknown),
            (ToolCategory::ShellBuild, "Mystery".to_string(), None)
        );
        let web = json!({ "toolCall": { "title": "Search the web" }, "_meta": { "kiro": { "consent": { "capability": "web_search" } } } });
        assert_eq!(permission_request(&web).0, ToolCategory::Network);
    }
}
