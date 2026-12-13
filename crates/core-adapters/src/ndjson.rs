//! Tier 3: structured NDJSON runner (Claude Code `-p --output-format stream-json`).
//!
//! Observational only: `claude -p` cannot ask this process for permission mid-turn, so tool
//! calls are recorded but not gated by `Broker`. Constrain it with the CLI's own flags.
use std::path::PathBuf;

use anvil_protocol::{AdapterManifest, EventKind};
use anvil_sandbox::SandboxPolicy;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{AdapterError, AdapterResult, EmittedEvent, EngineAdapter, TurnInput, TurnOutput};

const STDERR_CAP: usize = 8 * 1024;
const TURN_TIMEOUT_MS: u64 = 600_000;

/// Reassembles newline-delimited JSON from arbitrary byte chunks.
#[derive(Default)]
pub struct NdjsonParser {
    buf: Vec<u8>,
    /// Complete lines that were not valid JSON (kept for diagnostics, never dropped silently).
    pub bad_lines: Vec<String>,
}

impl NdjsonParser {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Value> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str(line) {
                Ok(v) => out.push(v),
                Err(_) => self.bad_lines.push(line.to_string()),
            }
        }
        out
    }
}

/// Turns one stream-json message into events. Returns `Some(result)` for the final message.
pub fn translate(msg: &Value, events: &mut Vec<EmittedEvent>) -> Option<Result<f64, String>> {
    let content = |m: &Value| {
        m["message"]["content"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    match msg["type"].as_str()? {
        "assistant" => {
            for b in content(msg) {
                match b["type"].as_str() {
                    Some("text") => events.push(EmittedEvent {
                        kind: EventKind::TextDelta,
                        payload: json!({ "text": b["text"] }),
                    }),
                    Some("thinking") => events.push(EmittedEvent {
                        kind: EventKind::TextDelta,
                        payload: json!({ "text": b["thinking"], "thinking": true }),
                    }),
                    Some("tool_use") => events.push(EmittedEvent {
                        kind: EventKind::ToolCall,
                        payload: json!({ "tool": b["name"], "id": b["id"], "input": b["input"] }),
                    }),
                    _ => {}
                }
            }
            None
        }
        "user" => {
            for b in content(msg).iter().filter(|b| b["type"] == "tool_result") {
                events.push(EmittedEvent {
                    kind: EventKind::ToolResult,
                    payload: json!({ "id": b["tool_use_id"], "ok": b["is_error"] != true }),
                });
            }
            None
        }
        "result" => {
            if msg["is_error"] == true {
                Some(Err(msg["result"]
                    .as_str()
                    .unwrap_or("claude reported an error")
                    .to_string()))
            } else {
                Some(Ok(msg["total_cost_usd"].as_f64().unwrap_or(0.0)))
            }
        }
        _ => None,
    }
}

pub struct NdjsonAdapter {
    manifest: AdapterManifest,
}

impl NdjsonAdapter {
    pub fn new(manifest: AdapterManifest) -> Self {
        Self { manifest }
    }
}

#[async_trait]
impl EngineAdapter for NdjsonAdapter {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    async fn run_turn(&self, input: TurnInput) -> AdapterResult<TurnOutput> {
        let bin = self
            .manifest
            .binary
            .as_ref()
            .ok_or_else(|| AdapterError::Execution("manifest has no [binary]".into()))?;
        let mut policy = SandboxPolicy::new(PathBuf::from(&input.worktree_path));
        policy.allow_network = true;
        policy.timeout_ms = TURN_TIMEOUT_MS;
        // ponytail: external CLIs need their own config dirs, so only tree-reaping applies here.
        let mut bin = bin.clone();
        if let Some(url) = &input.mcp_url
            && bin.command == "claude"
        {
            bin.args.extend(claude_mcp_args(url));
        }
        let mut sc = crate::spawn_external(&bin, policy)?;

        let line = json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": crate::engine_prompt(&input.prompt) }] }
        });
        let mut stdin = sc.child.stdin.take().expect("piped stdin");
        stdin.write_all(format!("{line}\n").as_bytes()).await?;
        drop(stdin); // EOF tells the CLI there are no more messages

        let mut stderr = sc.child.stderr.take().expect("piped stderr");
        let err_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = (&mut stderr)
                .take(STDERR_CAP as u64)
                .read_to_end(&mut buf)
                .await;
            String::from_utf8_lossy(&buf).into_owned()
        });

        let mut stdout = sc.child.stdout.take().expect("piped stdout");
        let (mut parser, mut events, mut chunk) =
            (NdjsonParser::default(), Vec::new(), [0u8; 4096]);
        let mut outcome = None;
        let read = async {
            loop {
                let n = stdout.read(&mut chunk).await?;
                if n == 0 {
                    return Ok::<_, std::io::Error>(());
                }
                for msg in parser.feed(&chunk[..n]) {
                    if let Some(r) = translate(&msg, &mut events) {
                        outcome = Some(r);
                    }
                }
                if outcome.is_some() {
                    return Ok(());
                }
            }
        };
        let timed =
            tokio::time::timeout(std::time::Duration::from_millis(TURN_TIMEOUT_MS), read).await;
        sc.kill_tree();
        let diag = err_task.await.unwrap_or_default();
        match (timed, outcome) {
            (Err(_), _) => Err(AdapterError::Execution("claude turn timed out".into())),
            (Ok(Err(e)), _) => Err(e.into()),
            (Ok(Ok(())), Some(Ok(cost_usd))) => Ok(TurnOutput {
                events,
                cost_usd,
                usage: Default::default(),
                quota: Vec::new(),
            }),
            (Ok(Ok(())), Some(Err(msg))) => Err(AdapterError::Execution(msg)),
            (Ok(Ok(())), None) => Err(AdapterError::Execution(format!(
                "stream ended without a result message. stderr: {}",
                diag.trim()
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_reassembles_lines_split_across_chunks() {
        let mut p = NdjsonParser::default();
        assert!(p.feed(b"{\"type\":\"assis").is_empty());
        let out = p.feed(b"tant\"}\n{\"type\":\"re");
        assert_eq!(out.len(), 1);
        let out = p.feed(b"sult\"}\nnot json\n\n");
        assert_eq!(out[0]["type"], "result");
        assert_eq!(p.bad_lines, vec!["not json"]);
    }

    #[test]
    fn translates_claude_messages() {
        let mut ev = Vec::new();
        let a = json!({"type":"assistant","message":{"content":[
            {"type":"text","text":"hi"},{"type":"tool_use","id":"t1","name":"Edit","input":{}}]}});
        assert!(translate(&a, &mut ev).is_none());
        let u = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1"}]}});
        translate(&u, &mut ev);
        assert_eq!(ev.len(), 3);
        assert_eq!(ev[2].kind, EventKind::ToolResult);
        let r = json!({"type":"result","is_error":false,"total_cost_usd":0.25});
        assert!(matches!(translate(&r, &mut ev), Some(Ok(c)) if c == 0.25));
        let e = json!({"type":"result","is_error":true,"result":"boom"});
        assert!(matches!(translate(&e, &mut ev), Some(Err(m)) if m == "boom"));
    }
}

/// Claude Code flags that add the gateway as MCP server `anvil` and let its tools run without
/// Claude's own prompt (`-p` cannot prompt; the gateway asks in Anvil instead).
fn claude_mcp_args(url: &str) -> [String; 4] {
    [
        "--mcp-config".into(),
        json!({ "mcpServers": { "anvil": { "type": "http", "url": url } } }).to_string(),
        "--allowedTools".into(),
        "mcp__anvil".into(),
    ]
}

#[cfg(test)]
mod mcp_tests {
    #[test]
    fn claude_gets_the_gateway_as_an_http_server() {
        let a = super::claude_mcp_args("http://127.0.0.1:7700/mcp/k");
        assert_eq!(a[0], "--mcp-config");
        let cfg: serde_json::Value = serde_json::from_str(&a[1]).unwrap();
        assert_eq!(
            cfg["mcpServers"]["anvil"]["url"],
            "http://127.0.0.1:7700/mcp/k"
        );
        assert_eq!(a[3], "mcp__anvil");
    }
}
