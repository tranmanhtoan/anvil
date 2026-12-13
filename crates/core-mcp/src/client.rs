//! Streamable-HTTP MCP client (spec 2025-06-18): one POST per JSON-RPC message, answered as
//! plain JSON or as an SSE stream that carries the response.
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::McpError;

const PROTOCOL: &str = "2025-06-18";

/// Where bearer tokens come from. `force_refresh` is set after a 401.
#[async_trait]
pub trait TokenSource: Send + Sync {
    async fn token(&self, force_refresh: bool) -> Result<Option<String>, McpError>;
}

#[derive(Default)]
struct Conn {
    session_id: Option<String>,
    ready: bool,
    next_id: u64,
}

pub struct Upstream {
    pub name: String,
    pub url: String,
    http: reqwest::Client,
    tokens: Arc<dyn TokenSource>,
    conn: Mutex<Conn>,
}

enum Retry {
    Refresh,
    Session,
    Fail(McpError),
}

impl Upstream {
    pub fn new(name: &str, url: &str, tokens: Arc<dyn TokenSource>) -> Self {
        Self {
            name: name.into(),
            url: url.into(),
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .expect("http client"),
            tokens,
            conn: Mutex::default(),
        }
    }

    /// `tools/list` with pagination folded in.
    pub async fn list_tools(&self) -> Result<Vec<Value>, McpError> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor
                .as_ref()
                .map_or(json!({}), |c| json!({ "cursor": c }));
            let res = self.request("tools/list", params).await?;
            out.extend(res["tools"].as_array().cloned().unwrap_or_default());
            match res["nextCursor"].as_str() {
                Some(c) if !c.is_empty() => cursor = Some(c.to_string()),
                _ => return Ok(out),
            }
        }
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, McpError> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
        .await
    }

    /// One request, with a handshake first and one retry after a 401 or an expired session.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        let mut conn = self.conn.lock().await;
        let mut refreshed = false;
        let mut reinit = false;
        loop {
            if !conn.ready {
                self.handshake(&mut conn, &mut refreshed).await?;
            }
            conn.next_id += 1;
            let id = conn.next_id;
            let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
            match self.post(&mut conn, &body, Some(id), refreshed).await {
                Ok(v) => return Ok(v),
                Err(Retry::Refresh) if !refreshed => refreshed = true,
                Err(Retry::Session) if !reinit => {
                    reinit = true;
                    conn.ready = false;
                    conn.session_id = None;
                }
                Err(Retry::Refresh) => return Err(self.rejected()),
                Err(Retry::Session) => return Err(McpError::Protocol("session expired".into())),
                Err(Retry::Fail(e)) => return Err(e),
            }
        }
    }

    fn rejected(&self) -> McpError {
        McpError::NeedsLogin(format!("{} rejected the token", self.name))
    }

    async fn handshake(&self, conn: &mut Conn, refreshed: &mut bool) -> Result<(), McpError> {
        loop {
            conn.next_id += 1;
            let id = conn.next_id;
            let init = json!({
                "jsonrpc": "2.0", "id": id, "method": "initialize",
                "params": {
                    "protocolVersion": PROTOCOL,
                    "capabilities": {},
                    "clientInfo": { "name": "anvil-gateway", "version": env!("CARGO_PKG_VERSION") }
                }
            });
            match self.post(conn, &init, Some(id), *refreshed).await {
                Ok(_) => break,
                Err(Retry::Refresh) if !*refreshed => *refreshed = true,
                Err(Retry::Refresh) => return Err(self.rejected()),
                Err(Retry::Session) => return Err(McpError::Protocol("session expired".into())),
                Err(Retry::Fail(e)) => return Err(e),
            }
        }
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        match self.post(conn, &note, None, *refreshed).await {
            Ok(_) => {}
            Err(Retry::Fail(e)) => return Err(e),
            Err(_) => {
                return Err(McpError::Protocol(
                    "initialized notification refused".into(),
                ));
            }
        }
        conn.ready = true;
        Ok(())
    }

    async fn post(
        &self,
        conn: &mut Conn,
        body: &Value,
        want_id: Option<u64>,
        force_refresh: bool,
    ) -> Result<Value, Retry> {
        let token = self
            .tokens
            .token(force_refresh)
            .await
            .map_err(Retry::Fail)?
            .ok_or_else(|| Retry::Fail(McpError::NeedsLogin(self.name.clone())))?;
        let mut req = self
            .http
            .post(&self.url)
            .bearer_auth(token)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", PROTOCOL)
            .json(body);
        if let Some(s) = &conn.session_id {
            req = req.header("mcp-session-id", s);
        }
        let res = req.send().await.map_err(|e| Retry::Fail(e.into()))?;
        let status = res.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Retry::Refresh);
        }
        if status == reqwest::StatusCode::NOT_FOUND && conn.session_id.is_some() {
            return Err(Retry::Session);
        }
        if let Some(s) = res
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            conn.session_id = Some(s.to_string());
        }
        if !status.is_success() {
            let text = res.text().await.unwrap_or_default();
            let text: String = text.chars().take(300).collect();
            return Err(Retry::Fail(McpError::Http(format!(
                "{} answered {status}: {text}",
                self.name
            ))));
        }
        let Some(want) = want_id else {
            return Ok(Value::Null);
        };
        let is_sse = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("text/event-stream"));
        let text = res.text().await.map_err(|e| Retry::Fail(e.into()))?;
        let msg = if is_sse {
            sse_messages(&text).into_iter().find(|m| m["id"] == want)
        } else {
            serde_json::from_str::<Value>(&text).ok()
        }
        .ok_or_else(|| {
            Retry::Fail(McpError::Protocol(format!(
                "{} sent no response",
                self.name
            )))
        })?;
        if let Some(err) = msg.get("error") {
            return Err(Retry::Fail(McpError::Rpc {
                code: err["code"].as_i64().unwrap_or(-32000),
                message: err["message"].as_str().unwrap_or("error").to_string(),
            }));
        }
        Ok(msg["result"].clone())
    }
}

/// JSON messages carried in `data:` lines of an SSE body.
pub(crate) fn sse_messages(body: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut data = String::new();
    for line in body.lines().chain(std::iter::once("")) {
        if let Some(d) = line.strip_prefix("data:") {
            data.push_str(d.trim_start());
        } else if line.is_empty() && !data.is_empty() {
            if let Ok(v) = serde_json::from_str(&data) {
                out.push(v);
            }
            data.clear();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_json_out_of_sse_bodies() {
        let body = "event: message\ndata: {\"id\":1,\ndata: \"x\":2}\n\ndata: {\"id\":3}\n\n";
        let m = sse_messages(body);
        assert_eq!(m.len(), 2);
        assert_eq!(m[1]["id"], 3);
    }
}
