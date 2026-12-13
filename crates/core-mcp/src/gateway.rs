//! The MCP server engines connect to. It merges the upstream servers' tools under
//! `<server>__<tool>` names (sorted, so the list is byte-stable) and asks the [`Authorizer`]
//! before every `tools/call`.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::{McpError, Upstream};

const SEPARATOR: &str = "__";
const LIST_TTL: Duration = Duration::from_secs(300);
const PROTOCOL: &str = "2025-06-18";

/// Who is calling: the Anvil session the connection token belongs to.
#[derive(Debug, Clone)]
pub struct CallContext {
    pub session_id: String,
}

/// What a call is about to do, as shown to the person who approves it.
#[derive(Debug, Clone)]
pub struct ToolDescriptor {
    pub server: String,
    pub tool: String,
    /// `annotations.readOnlyHint` of the tool, when the server declares one.
    pub read_only: Option<bool>,
    pub arguments: Value,
}

#[async_trait]
pub trait Authorizer: Send + Sync {
    /// `Err(reason)` refuses the call; the reason goes back to the model.
    async fn authorize(&self, ctx: &CallContext, call: &ToolDescriptor) -> Result<(), String>;
}

pub struct Gateway {
    upstreams: Vec<Arc<Upstream>>,
    cache: Mutex<HashMap<String, (Instant, Vec<Value>)>>,
}

impl Gateway {
    pub fn new(upstreams: Vec<Arc<Upstream>>) -> Self {
        Self {
            upstreams,
            cache: Mutex::default(),
        }
    }

    pub fn server_names(&self) -> Vec<String> {
        self.upstreams.iter().map(|u| u.name.clone()).collect()
    }

    /// Answers one JSON-RPC message; `None` for notifications and responses.
    pub async fn handle(
        &self,
        ctx: &CallContext,
        auth: &dyn Authorizer,
        msg: Value,
    ) -> Option<Value> {
        let id = msg.get("id").cloned()?;
        let method = msg["method"].as_str()?;
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL),
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "anvil-gateway", "version": env!("CARGO_PKG_VERSION") },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.tools().await })),
            "tools/call" => Ok(self.call(ctx, auth, &msg["params"]).await),
            other => Err((-32601, format!("method not supported: {other}"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        })
    }

    async fn upstream_tools(&self, up: &Upstream) -> Result<Vec<Value>, McpError> {
        let mut cache = self.cache.lock().await;
        if let Some((at, tools)) = cache.get(&up.name)
            && at.elapsed() < LIST_TTL
        {
            return Ok(tools.clone());
        }
        let tools = up.list_tools().await?;
        cache.insert(up.name.clone(), (Instant::now(), tools.clone()));
        Ok(tools)
    }

    /// Every reachable upstream tool, renamed and sorted. A server that is down or signed out
    /// contributes nothing.
    pub async fn tools(&self) -> Vec<Value> {
        let mut all = Vec::new();
        for up in &self.upstreams {
            let Ok(tools) = self.upstream_tools(up).await else {
                continue;
            };
            for mut t in tools {
                let Some(name) = t["name"].as_str().map(String::from) else {
                    continue;
                };
                t["name"] = json!(format!("{}{SEPARATOR}{name}", up.name));
                all.push(t);
            }
        }
        all.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        all
    }

    async fn call(&self, ctx: &CallContext, auth: &dyn Authorizer, params: &Value) -> Value {
        let full = params["name"].as_str().unwrap_or_default();
        let Some((up, tool)) = self.split(full) else {
            return failure(format!("unknown tool '{full}'"));
        };
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let read_only = self
            .upstream_tools(up)
            .await
            .ok()
            .and_then(|ts| ts.into_iter().find(|t| t["name"] == tool))
            .and_then(|t| t["annotations"]["readOnlyHint"].as_bool());
        let desc = ToolDescriptor {
            server: up.name.clone(),
            tool: tool.to_string(),
            read_only,
            arguments: arguments.clone(),
        };
        if let Err(reason) = auth.authorize(ctx, &desc).await {
            return failure(format!("Denied: {reason}"));
        }
        match up.call_tool(tool, arguments).await {
            Ok(v) => v,
            Err(e) => failure(e.to_string()),
        }
    }

    fn split<'a>(&self, full: &'a str) -> Option<(&Arc<Upstream>, &'a str)> {
        self.upstreams.iter().find_map(|u| {
            full.strip_prefix(u.name.as_str())
                .and_then(|r| r.strip_prefix(SEPARATOR))
                .map(|tool| (u, tool))
        })
    }
}

fn failure(text: String) -> Value {
    json!({ "isError": true, "content": [{ "type": "text", "text": text }] })
}
