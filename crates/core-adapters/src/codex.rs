//! Tier 1: Codex native RPC (`codex app-server`, line-delimited JSON-RPC without the
//! `"jsonrpc"` field).
//!
//! Flow per turn: `initialize` → `initialized` → `thread/start` → `turn/start`, then read
//! notifications until `turn/completed`. Codex asks the client before running commands or
//! applying file changes (`item/commandExecution/requestApproval`,
//! `item/fileChange/requestApproval`); each one goes through `Broker::authorize`, and file
//! changes outside the worktree are declined before the broker is asked.
//!
//! Verified against the public app-server docs: method names, the handshake, the approval
//! decision values and the `turn/start` override fields. Not verified against a live server:
//! the `agentMessage.text` and `fileChange.changes[].path` field names and the
//! `approvalPolicy = "untrusted"` value.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anvil_broker::{Broker, ToolCategory};
use anvil_protocol::{AdapterManifest, AutonomyTier, EventKind};
use anvil_sandbox::SandboxPolicy;
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::rpc::{Gate, Handler, Rpc, discard_stderr};
use crate::{AdapterError, AdapterResult, EmittedEvent, EngineAdapter, TurnInput, TurnOutput};

const TURN_TIMEOUT: Duration = Duration::from_secs(600);

pub struct CodexAdapter {
    manifest: AdapterManifest,
    broker: Arc<Broker>,
}

impl CodexAdapter {
    pub fn new(manifest: AdapterManifest, broker: Arc<Broker>) -> Self {
        Self { manifest, broker }
    }
}

struct Client {
    gate: Gate,
    events: Vec<EmittedEvent>,
    /// Paths proposed by each `fileChange` item, keyed by item id.
    file_changes: HashMap<String, Vec<String>>,
    done: Option<Result<(), String>>,
}

/// Usage windows from an `account/rateLimits/read` response (the user's own account, as the
/// logged-in Codex CLI reports it).
fn quota_windows(res: &Value) -> Vec<crate::QuotaWindow> {
    let snap = &res["rateLimits"];
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| {
            let w = &snap[key];
            let used = w["usedPercent"].as_u64()?;
            let mins = w["windowDurationMins"].as_i64();
            Some(crate::QuotaWindow {
                label: match mins {
                    Some(m) if m % 1440 == 0 => format!("{}-day window", m / 1440),
                    Some(m) if m % 60 == 0 => format!("{}-hour window", m / 60),
                    Some(m) => format!("{m}-minute window"),
                    None => key.to_string(),
                },
                used_percent: used.min(100) as u32,
                resets_at: w["resetsAt"].as_i64(),
                window_mins: mins,
            })
        })
        .collect()
}

fn command_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => "command".into(),
    }
}

impl Client {
    async fn approve_file_change(&self, p: &Value) -> Result<(), String> {
        let item = p["itemId"].as_str().unwrap_or("");
        let mut paths = self.file_changes.get(item).cloned().unwrap_or_default();
        if let Some(root) = p["grantRoot"].as_str() {
            paths.push(root.to_string());
        }
        if paths.is_empty() {
            return Err("file change with no known paths".into());
        }
        for path in &paths {
            self.gate
                .policy
                .check_write(Path::new(path))
                .map_err(|e| e.to_string())?;
        }
        self.gate
            .authorize("apply_patch", ToolCategory::FsWrite, &paths.join(", "))
            .await
    }
}

#[async_trait]
impl Handler for Client {
    fn notification(&mut self, method: &str, p: &Value) {
        let item = &p["item"];
        let id = item["id"].clone();
        match (method, item["type"].as_str()) {
            ("item/started", Some("commandExecution")) => self.events.push(EmittedEvent {
                kind: EventKind::ToolCall,
                payload: json!({ "tool": "command", "id": id, "command": command_text(&item["command"]) }),
            }),
            ("item/started", Some("fileChange")) => {
                let paths: Vec<String> = item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["path"].as_str().map(String::from))
                    .collect();
                self.events.push(EmittedEvent {
                    kind: EventKind::ToolCall,
                    payload: json!({ "tool": "file_change", "id": id, "paths": paths }),
                });
                if let Some(k) = id.as_str() {
                    self.file_changes.insert(k.to_string(), paths);
                }
            }
            ("item/started", Some("mcpToolCall")) => self.events.push(EmittedEvent {
                kind: EventKind::ToolCall,
                payload: json!({
                    "tool": format!("{}/{}", item["server"].as_str().unwrap_or("mcp"), item["tool"].as_str().unwrap_or("tool")),
                    "id": id,
                    "args": item["arguments"],
                }),
            }),
            ("item/completed", Some("agentMessage")) => self.events.push(EmittedEvent {
                kind: EventKind::TextDelta,
                payload: json!({ "text": item["text"] }),
            }),
            ("item/completed", Some("commandExecution" | "fileChange" | "mcpToolCall")) => {
                self.events.push(EmittedEvent {
                    kind: EventKind::ToolResult,
                    payload: json!({ "id": id, "ok": item["status"] == "completed", "status": item["status"] }),
                })
            }
            ("turn/completed", _) => {
                let turn = &p["turn"];
                self.done = Some(match turn["status"].as_str() {
                    Some("completed") => Ok(()),
                    other => Err(turn["error"]["message"]
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| format!("turn ended with status {other:?}"))),
                });
            }
            _ => {}
        }
    }

    async fn request(&mut self, method: &str, p: &Value) -> Result<Value, (i64, String)> {
        let decision = |r: Result<(), String>| json!({ "decision": if r.is_ok() { "accept" } else { "decline" } });
        match method {
            "item/commandExecution/requestApproval" => {
                let network = !p["networkApprovalContext"].is_null();
                let cat = if network {
                    ToolCategory::Network
                } else {
                    ToolCategory::ShellBuild
                };
                let cmd = command_text(&p["command"]);
                Ok(decision(self.gate.authorize("shell", cat, &cmd).await))
            }
            // An MCP server (for example Atlassian's) asks before a tool acts. Only a bare
            // approval question is answered, and only through the broker; anything that asks
            // the user to fill in a form is declined.
            "mcpServer/elicitation/request" => {
                let server = p["serverName"].as_str().unwrap_or("mcp");
                // The gateway already put this call behind an Anvil approval.
                if server == "anvil" {
                    return Ok(json!({ "action": "accept" }));
                }
                let message = p["message"].as_str().unwrap_or("MCP tool call");
                let bare = p["mode"] == "form"
                    && p["requestedSchema"]["properties"]
                        .as_object()
                        .is_none_or(|o| o.is_empty());
                let ok = bare
                    && self
                        .gate
                        .authorize(
                            "mcp",
                            ToolCategory::Network,
                            &format!("{server}: {message}"),
                        )
                        .await
                        .is_ok();
                Ok(json!({ "action": if ok { "accept" } else { "decline" } }))
            }
            "item/fileChange/requestApproval" => Ok(decision(self.approve_file_change(p).await)),
            // ponytail: extra sandbox permissions are never granted; the turn's sandboxPolicy
            // is the ceiling. Route these through the broker if agents start needing them.
            "item/permissions/requestApproval" => Ok(json!({ "permissions": {} })),
            other => Err((-32601, format!("method not supported: {other}"))),
        }
    }

    fn finished(&self) -> bool {
        self.done.is_some()
    }
}

#[async_trait]
impl EngineAdapter for CodexAdapter {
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
            false,
        );
        let tier = input.autonomy_tier;
        let mut h = Client {
            gate: Gate {
                broker: self.broker.clone(),
                policy,
                session_id: input.session_id.clone(),
                tier,
            },
            events: Vec::new(),
            file_changes: HashMap::new(),
            done: None,
        };
        let mut quota = Vec::new();
        let cwd = input.worktree_path.to_string_lossy().into_owned();
        // Codex's own sandbox is a second fence; the broker decides each approval.
        let sandbox = if tier == AutonomyTier::ReadOnly {
            json!({ "type": "readOnly" })
        } else {
            json!({ "type": "workspaceWrite", "writableRoots": [cwd], "networkAccess": tier == AutonomyTier::High })
        };
        let turn = async {
            rpc.call(
                &mut h,
                "initialize",
                json!({ "clientInfo": { "name": "anvil", "title": "Anvil", "version": env!("CARGO_PKG_VERSION") } }),
            )
            .await?;
            rpc.notify("initialized", json!({})).await?;
            // Anvil's gateway joins the user's own Codex MCP servers as `anvil`; it asks before
            // every call itself.
            let start = match &input.mcp_url {
                Some(url) => json!({ "config": { "mcp_servers": { "anvil": { "url": url } } } }),
                None => json!({}),
            };
            let t = rpc.call(&mut h, "thread/start", start).await?;
            let thread_id = t["thread"]["id"]
                .as_str()
                .ok_or_else(|| {
                    AdapterError::Execution("thread/start returned no thread id".into())
                })?
                .to_string();
            // ponytail: a new thread per turn, so Codex keeps no memory between turns. Store the
            // thread id and use thread/resume when multi-turn context matters.
            rpc.call(
                &mut h,
                "turn/start",
                json!({
                    "threadId": thread_id,
                    "input": [{ "type": "text", "text": crate::engine_prompt(&input.prompt) }],
                    "cwd": cwd,
                    "approvalPolicy": "untrusted",
                    "sandboxPolicy": sandbox,
                }),
            )
            .await?;
            rpc.pump_until_done(&mut h).await?;
            // Best effort: usage limits of the account, from Codex itself. Never fails the turn.
            if let Ok(Ok(res)) = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                rpc.call(&mut h, "account/rateLimits/read", json!(null)),
            )
            .await
            {
                quota = quota_windows(&res);
            }
            Ok(())
        };
        let res = tokio::time::timeout(TURN_TIMEOUT, turn).await;
        child.kill_tree();
        match res {
            Err(_) => Err(AdapterError::Execution("Codex turn timed out".into())),
            Ok(Err(e)) => Err(e),
            Ok(Ok(())) => match h.done {
                Some(Ok(())) => Ok(TurnOutput {
                    events: h.events,
                    cost_usd: 0.0,
                    usage: Default::default(),
                    quota,
                }),
                Some(Err(m)) => Err(AdapterError::Execution(m)),
                None => Err(AdapterError::Execution("turn did not complete".into())),
            },
        }
    }
}

#[cfg(test)]
mod quota_tests {
    use super::*;

    #[test]
    fn reads_both_windows_from_a_real_response_shape() {
        let res = json!({"rateLimits": {
            "primary": {"usedPercent": 37, "windowDurationMins": 300, "resetsAt": 1797102503},
            "secondary": {"usedPercent": 16, "windowDurationMins": 10080, "resetsAt": null}
        }});
        let w = quota_windows(&res);
        assert_eq!(w.len(), 2);
        assert_eq!(
            (w[0].label.as_str(), w[0].used_percent),
            ("5-hour window", 37)
        );
        assert_eq!(w[0].resets_at, Some(1797102503));
        assert_eq!(w[1].label, "7-day window");
        assert_eq!(w[1].resets_at, None);
        assert!(quota_windows(&json!({"rateLimits": {"primary": null}})).is_empty());
    }
}

#[cfg(test)]
mod mcp_tests {
    use super::*;

    fn client(tier: AutonomyTier) -> Client {
        let store = anvil_store::Store::open_in_memory().unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(16);
        let broker = Arc::new(Broker::new(
            store,
            tx,
            anvil_broker::HookBus::new(vec![]).unwrap(),
            anvil_broker::TurnRateLimiter::per_minute(100),
        ));
        Client {
            gate: Gate {
                broker,
                policy: SandboxPolicy::new(PathBuf::from("/tmp")),
                session_id: "s".into(),
                tier,
            },
            events: Vec::new(),
            file_changes: HashMap::new(),
            done: None,
        }
    }

    #[test]
    fn mcp_tool_calls_show_up_as_events() {
        let mut c = client(AutonomyTier::Low);
        c.notification(
            "item/started",
            &json!({"item": {"type": "mcpToolCall", "id": "i1", "server": "atlassian", "tool": "searchJira", "arguments": {"q": "x"}}}),
        );
        c.notification(
            "item/completed",
            &json!({"item": {"type": "mcpToolCall", "id": "i1", "status": "completed"}}),
        );
        assert_eq!(c.events.len(), 2);
        assert_eq!(c.events[0].payload["tool"], "atlassian/searchJira");
        assert_eq!(c.events[1].payload["ok"], true);
    }

    #[tokio::test]
    async fn a_form_elicitation_is_declined_and_a_bare_one_goes_through_the_broker() {
        let mut c = client(AutonomyTier::ReadOnly);
        let form = json!({"serverName": "atlassian", "mode": "form", "message": "Fill in", "requestedSchema": {"properties": {"x": {}}}});
        let r = c
            .request("mcpServer/elicitation/request", &form)
            .await
            .unwrap();
        assert_eq!(r["action"], "decline");
        // read_only tier never allows a network category action, so the bare one is declined too.
        let bare = json!({"serverName": "atlassian", "mode": "form", "message": "Create issue?", "requestedSchema": {"properties": {}}});
        let r = c
            .request("mcpServer/elicitation/request", &bare)
            .await
            .unwrap();
        assert_eq!(r["action"], "decline");
    }
}
