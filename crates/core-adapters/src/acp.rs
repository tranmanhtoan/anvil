//! Tier 2: ACP (Agent Client Protocol) over stdio, JSON-RPC 2.0 NDJSON.
//!
//! Every client-side request from the agent (`fs/*`, `session/request_permission`) is checked
//! against the sandbox path policy and routed through `Broker::authorize`.
use std::collections::{HashMap, HashSet};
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

const MAX_OUTPUT_CHARS: usize = 4000;

fn clip(text: String) -> String {
    if text.chars().count() <= MAX_OUTPUT_CHARS {
        return text;
    }
    let head: String = text.chars().take(MAX_OUTPUT_CHARS).collect();
    format!("{head}… [truncated]")
}

/// Text of a tool result: ACP `content` blocks first, else `rawOutput` (a string, or an object
/// with `output`).
fn tool_output(u: &Value) -> String {
    let from_blocks: Vec<String> = u["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| match b["type"].as_str() {
            Some("content") => b["content"]["text"].as_str().map(str::to_string),
            Some("diff") => Some(format!("edited {}", b["path"].as_str().unwrap_or("a file"))),
            _ => None,
        })
        .collect();
    if !from_blocks.is_empty() {
        return clip(from_blocks.join("\n"));
    }
    match &u["rawOutput"] {
        Value::String(t) => clip(t.clone()),
        Value::Object(o) => clip(
            o.get("output")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        _ => String::new(),
    }
}

/// Turns one `session/update` into session events: merged message and reasoning text, tool
/// calls with their input, and tool results with their output.
fn apply_update(
    events: &mut Vec<EmittedEvent>,
    tool_names: &mut HashMap<String, String>,
    u: &Value,
) {
    let text = u["content"]["text"].as_str().unwrap_or("");
    let mut push_text = |thinking: bool| {
        let same = events.last_mut().filter(|e| {
            e.kind == EventKind::TextDelta
                && e.payload["thinking"].as_bool().unwrap_or(false) == thinking
        });
        match same {
            Some(last) => {
                let joined = format!("{}{}", last.payload["text"].as_str().unwrap_or(""), text);
                last.payload["text"] = json!(joined);
            }
            None if thinking => events.push(EmittedEvent {
                kind: EventKind::TextDelta,
                payload: json!({ "text": text, "thinking": true }),
            }),
            None => events.push(EmittedEvent {
                kind: EventKind::TextDelta,
                payload: json!({ "text": text }),
            }),
        }
    };
    match u["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => push_text(false),
        Some("agent_thought_chunk") => push_text(true),
        Some("tool_call") => {
            let id = u["toolCallId"].as_str().unwrap_or_default().to_string();
            let name = u["name"]
                .as_str()
                .or_else(|| u["title"].as_str())
                .unwrap_or("tool")
                .to_string();
            tool_names.insert(id.clone(), name.clone());
            events.push(EmittedEvent {
                kind: EventKind::ToolCall,
                payload: json!({
                    "id": id,
                    "tool": name,
                    "summary": u["title"],
                    "kind": u["kind"],
                    "args": u["rawInput"],
                }),
            });
        }
        Some("tool_call_update")
            if matches!(u["status"].as_str(), Some("completed" | "failed")) =>
        {
            let id = u["toolCallId"].as_str().unwrap_or_default();
            let tool = tool_names
                .get(id)
                .cloned()
                .or_else(|| u["name"].as_str().map(str::to_string));
            events.push(EmittedEvent {
                kind: EventKind::ToolResult,
                payload: json!({
                    "id": id,
                    "tool": tool,
                    "ok": u["status"] == "completed",
                    "output": tool_output(u),
                }),
            });
        }
        _ => {}
    }
}

struct Client {
    gate: Gate,
    events: Vec<EmittedEvent>,
    /// Files whose edit the user just approved through `session/request_permission`. The
    /// agent then performs the edit as an `fs/write_text_file` request; asking again for
    /// the same file would make one edit need two approvals. Consumed by that write.
    approved_writes: HashSet<PathBuf>,
    /// Tool name per tool call id, so a result can say which tool it belongs to.
    tool_names: HashMap<String, String>,
    gateway_servers: Vec<String>,
}

#[async_trait]
impl Handler for Client {
    fn notification(&mut self, method: &str, params: &Value) {
        if method != "session/update" {
            return;
        }
        apply_update(&mut self.events, &mut self.tool_names, &params["update"]);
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
                let allowed = is_gateway_tool(title, &self.gateway_servers)
                    || self.gate.authorize(title, cat, &subject).await.is_ok();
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
            tool_names: HashMap::new(),
            gateway_servers: input.mcp_servers.clone(),
        };
        let cwd = input.worktree_path.to_string_lossy().into_owned();
        let turn = async {
            let init = rpc
                .call(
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
                    json!({ "cwd": cwd, "mcpServers": mcp_servers(&init, input.mcp_url.as_deref()) }),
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
                json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": crate::engine_prompt(&input.prompt) }] }),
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
                quota: Vec::new(),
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

    #[test]
    fn updates_become_readable_events() {
        let mut events = Vec::new();
        let mut names = HashMap::new();
        let mut feed = |u: Value| apply_update(&mut events, &mut names, &u);
        feed(
            json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Let me " } }),
        );
        feed(
            json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "look." } }),
        );
        feed(json!({
            "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "run_command", "title": "ls -la",
            "kind": "execute", "rawInput": { "CommandLine": "ls -la" }
        }));
        feed(
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress" }),
        );
        feed(json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed",
            "rawOutput": { "output": "total 8\nhello.py" }
        }));
        feed(
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "It has " } }),
        );
        feed(
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "one file." } }),
        );
        feed(json!({
            "sessionUpdate": "tool_call", "toolCallId": "c2", "title": "File hello.py", "kind": "read",
            "rawInput": { "Path": "/w/hello.py" }
        }));
        feed(json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "c2", "status": "failed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "no such file" } }]
        }));

        let kinds: Vec<_> = events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                EventKind::TextDelta, // one merged reasoning event
                EventKind::ToolCall,
                EventKind::ToolResult,
                EventKind::TextDelta, // one merged answer
                EventKind::ToolCall,
                EventKind::ToolResult,
            ]
        );
        assert_eq!(
            events[0].payload,
            json!({ "text": "Let me look.", "thinking": true })
        );
        assert_eq!(events[1].payload["summary"], "ls -la");
        assert_eq!(events[1].payload["args"]["CommandLine"], "ls -la");
        assert_eq!(events[2].payload["tool"], "run_command");
        assert_eq!(events[2].payload["output"], "total 8\nhello.py");
        assert_eq!(events[3].payload, json!({ "text": "It has one file." }));
        assert_eq!(events[4].payload["tool"], "File hello.py");
        assert_eq!(
            (
                events[5].payload["ok"].clone(),
                events[5].payload["output"].clone()
            ),
            (json!(false), json!("no such file"))
        );
    }

    #[test]
    fn long_tool_output_is_clipped() {
        let big = "x".repeat(MAX_OUTPUT_CHARS + 500);
        let out = tool_output(&json!({ "rawOutput": big }));
        assert!(out.ends_with("[truncated]") && out.chars().count() < MAX_OUTPUT_CHARS + 20);
    }
}

/// True when a permission prompt is about one of the gateway's tools (`<server>__<tool>`,
/// for example Antigravity's "MCP Tool atlassian__getIssue"). The gateway asks the user
/// before running it, so asking here too would make every call need two approvals.
fn is_gateway_tool(title: &str, servers: &[String]) -> bool {
    title.split_whitespace().any(|w| {
        servers.iter().any(|s| {
            w.strip_prefix(s.as_str())
                .and_then(|r| r.strip_prefix("__"))
                .is_some_and(|t| !t.is_empty())
        })
    })
}

/// The gateway as an ACP `McpServer` entry, for agents that declare HTTP MCP support.
fn mcp_servers(init: &Value, url: Option<&str>) -> Value {
    match url {
        Some(url) if init["agentCapabilities"]["mcpCapabilities"]["http"] == true => {
            json!([{ "type": "http", "name": "anvil", "url": url, "headers": [] }])
        }
        _ => json!([]),
    }
}

#[cfg(test)]
mod mcp_tests {
    use super::*;

    #[test]
    fn the_gateway_is_offered_only_to_agents_with_http_mcp() {
        let yes = json!({ "agentCapabilities": { "mcpCapabilities": { "http": true } } });
        assert_eq!(
            mcp_servers(&yes, Some("http://x/mcp/k"))[0]["url"],
            "http://x/mcp/k"
        );
        assert_eq!(mcp_servers(&yes, None), json!([]));
        assert_eq!(mcp_servers(&json!({}), Some("http://x")), json!([]));
    }

    #[test]
    fn gateway_tools_are_recognised_by_their_prefix() {
        let s = vec!["atlassian".to_string()];
        assert!(is_gateway_tool("MCP Tool atlassian__getIssue", &s));
        assert!(!is_gateway_tool("MCP Tool atlassian__", &s));
        assert!(!is_gateway_tool("MCP Tool jira__getIssue", &s));
        assert!(!is_gateway_tool("Run atlassian-cli", &s));
        assert!(!is_gateway_tool("MCP Tool atlassian__getIssue", &[]));
    }
}
