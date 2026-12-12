//! Line-delimited JSON-RPC peer shared by the ACP and Codex runners, plus the broker gate
//! both use to answer the agent's permission/fs requests.
use std::sync::Arc;

use anvil_broker::{Broker, ToolCategory, ToolRequest, Verdict};
use anvil_protocol::AutonomyTier;
use anvil_sandbox::SandboxPolicy;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};

use crate::{AdapterError, AdapterResult};

/// Handles traffic initiated by the agent while we wait for a response.
#[async_trait]
pub trait Handler: Send {
    /// Agent-to-client request. `Err((code, message))` becomes a JSON-RPC error response.
    async fn request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)>;
    fn notification(&mut self, method: &str, params: &Value);
    /// True once the handler has seen what it waits for (used by [`Rpc::pump_until_done`]).
    fn finished(&self) -> bool {
        false
    }
}

pub struct Rpc {
    stdin: ChildStdin,
    lines: tokio::io::Lines<BufReader<ChildStdout>>,
    next_id: u64,
    /// ACP requires `"jsonrpc":"2.0"`; Codex app-server omits it.
    jsonrpc_field: bool,
}

impl Rpc {
    pub fn new(stdin: ChildStdin, stdout: ChildStdout, jsonrpc_field: bool) -> Self {
        Self {
            stdin,
            lines: BufReader::new(stdout).lines(),
            next_id: 0,
            jsonrpc_field,
        }
    }

    async fn send(&mut self, mut v: Value) -> AdapterResult<()> {
        if self.jsonrpc_field {
            v["jsonrpc"] = json!("2.0");
        }
        self.stdin.write_all(format!("{v}\n").as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    pub async fn notify(&mut self, method: &str, params: Value) -> AdapterResult<()> {
        self.send(json!({ "method": method, "params": params }))
            .await
    }

    /// Sends a request and pumps incoming traffic until its response arrives.
    pub async fn call(
        &mut self,
        h: &mut dyn Handler,
        method: &str,
        params: Value,
    ) -> AdapterResult<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "id": id, "method": method, "params": params }))
            .await?;
        self.pump(h, Some((id, method)))
            .await?
            .ok_or_else(|| AdapterError::Execution(format!("no response to '{method}'")))
    }

    /// Pumps incoming traffic until `h.finished()`.
    pub async fn pump_until_done(&mut self, h: &mut dyn Handler) -> AdapterResult<()> {
        self.pump(h, None).await.map(|_| ())
    }

    async fn pump(
        &mut self,
        h: &mut dyn Handler,
        want: Option<(u64, &str)>,
    ) -> AdapterResult<Option<Value>> {
        loop {
            if want.is_none() && h.finished() {
                return Ok(None);
            }
            let line = self.lines.next_line().await?.ok_or_else(|| {
                let what = want.map_or("turn completion", |w| w.1);
                AdapterError::Execution(format!("agent exited while waiting for {what}"))
            })?;
            // Strict framing: anything that is not a JSON object is ignored, not interpreted.
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match (msg.get("id"), msg["method"].as_str()) {
                (Some(rid), Some(m)) => {
                    let reply = match h.request(m, &msg["params"]).await {
                        Ok(r) => json!({ "id": rid, "result": r }),
                        Err((code, message)) => {
                            json!({ "id": rid, "error": { "code": code, "message": message } })
                        }
                    };
                    self.send(reply).await?;
                }
                (None, Some(m)) => h.notification(m, &msg["params"]),
                (Some(rid), None) => {
                    if let Some((_, method)) = want.filter(|(id, _)| *rid == json!(id)) {
                        if let Some(e) = msg.get("error") {
                            return Err(AdapterError::Execution(format!("'{method}' failed: {e}")));
                        }
                        return Ok(Some(msg["result"].clone()));
                    }
                }
                _ => {}
            }
        }
    }
}

/// Drains the child's stderr so a chatty agent cannot block on a full pipe.
pub fn discard_stderr(child: &mut tokio::process::Child) {
    if let Some(mut err) = child.stderr.take() {
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut err, &mut tokio::io::sink()).await;
        });
    }
}

/// Session context for routing an agent's tool requests through `Broker::authorize`.
pub struct Gate {
    pub broker: Arc<Broker>,
    pub policy: SandboxPolicy,
    pub session_id: String,
    pub tier: AutonomyTier,
}

impl Gate {
    pub async fn authorize(
        &self,
        tool: &str,
        cat: ToolCategory,
        subject: &str,
    ) -> Result<(), String> {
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
            Ok(Verdict::Denied { reason }) => Err(format!("denied: {reason}")),
            Err(e) => Err(e.to_string()),
        }
    }
}
