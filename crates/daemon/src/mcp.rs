//! MCP gateway in `anvild`: the user's MCP servers (`<data dir>/mcp/servers.json`), their
//! sign-in, and the `/mcp/<key>` endpoint engines connect to during a turn. Every tool call
//! asks the user (category `mcp`) unless they chose "always allow" for that tool.
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use anvil_broker::{Broker, ToolCategory, ToolRequest, Verdict};
use anvil_mcp::{Authorizer, CallContext, Gateway, OAuthStore, ToolDescriptor, Upstream};
use anvil_protocol::AutonomyTier;
use anvil_store::Store;
use async_trait::async_trait;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ApiError, AppState};

const ALWAYS_KEY: &str = "mcp_always_allow";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerConfig {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerView {
    pub name: String,
    pub url: String,
    pub signed_in: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct McpOverview {
    pub servers: Vec<ServerView>,
    /// Tools the user allowed for good, as `server/tool`.
    pub always_allowed: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LoginResponse {
    pub authorize_url: String,
}

struct Turn {
    session_id: String,
    tier: AutonomyTier,
    cwd: PathBuf,
}

pub struct McpHub {
    dir: PathBuf,
    oauth: OAuthStore,
    gateway: RwLock<Arc<Gateway>>,
    servers: RwLock<Vec<ServerConfig>>,
    /// Connection keys of running turns. A key is valid only while its turn runs.
    turns: Mutex<HashMap<String, Turn>>,
    base_url: RwLock<String>,
}

impl McpHub {
    pub fn new(data_dir: &std::path::Path) -> Self {
        let dir = data_dir.join("mcp");
        let oauth = OAuthStore::new(dir.join("tokens"));
        let servers: Vec<ServerConfig> = std::fs::read(dir.join("servers.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let hub = Self {
            dir,
            oauth,
            gateway: RwLock::new(Arc::new(Gateway::new(vec![]))),
            servers: RwLock::new(servers),
            turns: Mutex::default(),
            base_url: RwLock::new("http://127.0.0.1:7700".into()),
        };
        hub.rebuild();
        hub
    }

    /// Address engines use to reach `anvild` (set once the listener is bound).
    pub fn set_base_url(&self, url: String) {
        *self.base_url.write().expect("lock") = url;
    }

    fn rebuild(&self) {
        let ups = self
            .servers
            .read()
            .expect("lock")
            .iter()
            .map(|s| Arc::new(Upstream::new(&s.name, &s.url, self.oauth.source(&s.name))))
            .collect();
        *self.gateway.write().expect("lock") = Arc::new(Gateway::new(ups));
    }

    fn save(&self, servers: &[ServerConfig]) -> Result<(), ApiError> {
        std::fs::create_dir_all(&self.dir).map_err(|e| ApiError::Internal(e.to_string()))?;
        std::fs::write(
            self.dir.join("servers.json"),
            serde_json::to_vec_pretty(servers).expect("serializable"),
        )
        .map_err(|e| ApiError::Internal(e.to_string()))
    }

    fn server(&self, name: &str) -> Result<ServerConfig, ApiError> {
        self.servers
            .read()
            .expect("lock")
            .iter()
            .find(|s| s.name == name)
            .cloned()
            .ok_or_else(|| ApiError::NotFound(format!("no MCP server called '{name}'")))
    }

    /// Registers a gateway key without a configured server (tests of the HTTP guard only).
    #[cfg(test)]
    pub(crate) fn insert_test_turn(&self, key: &str, session_id: &str) {
        self.turns.lock().expect("lock").insert(
            key.into(),
            Turn {
                session_id: session_id.into(),
                tier: AutonomyTier::Low,
                cwd: PathBuf::from("."),
            },
        );
    }

    /// Opens the gateway for one turn. `None` when no server is configured. The key is
    /// revoked when the returned guard is dropped.
    pub fn open_turn(
        self: &Arc<Self>,
        session_id: &str,
        tier: AutonomyTier,
        cwd: PathBuf,
    ) -> Option<TurnGuard> {
        if self.servers.read().expect("lock").is_empty() {
            return None;
        }
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        self.turns.lock().expect("lock").insert(
            key.clone(),
            Turn {
                session_id: session_id.into(),
                tier,
                cwd,
            },
        );
        let url = format!("{}/mcp/{key}", self.base_url.read().expect("lock"));
        let servers = self
            .servers
            .read()
            .expect("lock")
            .iter()
            .map(|s| s.name.clone())
            .collect();
        Some(TurnGuard {
            hub: self.clone(),
            key,
            url,
            servers,
        })
    }
}

pub struct TurnGuard {
    hub: Arc<McpHub>,
    key: String,
    pub url: String,
    pub servers: Vec<String>,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.hub.turns.lock().expect("lock").remove(&self.key);
    }
}

fn always_allowed(store: &Store) -> BTreeSet<String> {
    store
        .get_setting(ALWAYS_KEY)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

fn set_always_allowed(store: &Store, set: &BTreeSet<String>) -> Result<(), ApiError> {
    store.set_setting(
        ALWAYS_KEY,
        &serde_json::to_string(set).expect("serializable"),
    )?;
    Ok(())
}

/// Approval `tool_name` of a gateway call; also the "always allow" key. Dispatch tools such
/// as Atlassian's `executeRead` / `executeWrite` carry the real operation in `name`, so it is
/// part of the key: allowing `listJiraProjects` for good does not allow every read.
fn tool_key(call: &ToolDescriptor) -> String {
    match call.arguments["name"].as_str() {
        Some(op) if call.tool.starts_with("execute") => {
            format!("{}/{}:{op}", call.server, call.tool)
        }
        _ => format!("{}/{}", call.server, call.tool),
    }
}

/// Called when an approval is resolved with `remember`: only `mcp` approvals can be remembered.
pub(crate) fn remember(store: &Store, approval: &anvil_protocol::Approval) -> Result<(), ApiError> {
    if approval.category != ToolCategory::Mcp.as_str() {
        return Err(ApiError::BadRequest(
            "only external (MCP) tools can be allowed for good".into(),
        ));
    }
    let mut set = always_allowed(store);
    set.insert(approval.tool_name.clone());
    set_always_allowed(store, &set)
}

struct BrokerAuth {
    broker: Arc<Broker>,
    store: Store,
    tier: AutonomyTier,
    cwd: PathBuf,
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect::<String>() + "…"
    }
}

#[async_trait]
impl Authorizer for BrokerAuth {
    async fn authorize(&self, ctx: &CallContext, call: &ToolDescriptor) -> Result<(), String> {
        let key = tool_key(call);
        if always_allowed(&self.store).contains(&key) {
            return Ok(());
        }
        let kind = match call.read_only {
            Some(true) => "reads",
            _ => "may change data",
        };
        let req = ToolRequest {
            session_id: ctx.session_id.clone(),
            tier: self.tier,
            tool_name: key,
            category: ToolCategory::Mcp,
            subject: format!(
                "{} ({kind}) {}",
                call.tool,
                clip(&call.arguments.to_string(), 600)
            ),
            cwd: self.cwd.clone(),
            hook_depth: 0,
        };
        match self.broker.authorize(&req).await {
            Ok(Verdict::Allowed { .. }) => Ok(()),
            Ok(Verdict::Denied { reason }) => Err(reason),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// `POST /mcp/{key}`: the MCP endpoint (Streamable HTTP, JSON answers) for a running turn.
/// The key in the path is the credential; browser requests are refused.
pub(crate) async fn endpoint(
    State(state): State<AppState>,
    AxumPath(key): AxumPath<String>,
    parts: axum::http::request::Parts,
    body: Bytes,
) -> Response {
    if !from_loopback(&state, &parts) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let headers = parts.headers;
    if headers.contains_key("origin") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some((session_id, tier, cwd)) = state
        .mcp
        .turns
        .lock()
        .expect("lock")
        .get(&key)
        .map(|t| (t.session_id.clone(), t.tier, t.cwd.clone()))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } })),
        )
            .into_response();
    };
    let gateway = state.mcp.gateway.read().expect("lock").clone();
    let auth = BrokerAuth {
        broker: state.broker.clone(),
        store: state.store.clone(),
        tier,
        cwd,
    };
    let ctx = CallContext { session_id };
    let one = |m: Value| {
        let gateway = gateway.clone();
        let ctx = ctx.clone();
        let auth = &auth;
        async move { gateway.handle(&ctx, auth, m).await }
    };
    let reply = match msg {
        Value::Array(batch) => {
            let mut out = Vec::new();
            for m in batch {
                out.extend(one(m).await);
            }
            (!out.is_empty()).then_some(Value::Array(out))
        }
        m => one(m).await,
    };
    match reply {
        Some(v) => Json(v).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// `GET /mcp/{key}`: no server-initiated stream.
pub(crate) async fn endpoint_get(
    State(state): State<AppState>,
    parts: axum::http::request::Parts,
) -> StatusCode {
    if !from_loopback(&state, &parts) {
        return StatusCode::NOT_FOUND;
    }
    StatusCode::METHOD_NOT_ALLOWED
}

/// The gateway answers only local engines: a non-loopback bind must not expose it.
fn from_loopback(state: &AppState, parts: &axum::http::request::Parts) -> bool {
    let peer = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);
    crate::auth::is_loopback_peer(peer, state.trust_unknown_peer)
}

pub(crate) async fn overview(State(state): State<AppState>) -> Json<McpOverview> {
    let servers = state
        .mcp
        .servers
        .read()
        .expect("lock")
        .iter()
        .map(|s| ServerView {
            name: s.name.clone(),
            url: s.url.clone(),
            signed_in: state.mcp.oauth.is_signed_in(&s.name),
        })
        .collect();
    Json(McpOverview {
        servers,
        always_allowed: always_allowed(&state.store).into_iter().collect(),
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !name.contains("--")
}

pub(crate) async fn add_server(
    State(state): State<AppState>,
    Json(req): Json<ServerConfig>,
) -> Result<Json<McpOverview>, ApiError> {
    if !valid_name(&req.name) {
        return Err(ApiError::BadRequest(
            "name: letters, digits and single dashes, at most 32 characters".into(),
        ));
    }
    if req.name == anvil_mcp::RESERVED_SERVER {
        return Err(ApiError::BadRequest(format!(
            "'{}' is reserved for Anvil's own tools",
            req.name
        )));
    }
    let url = url_ok(&req.url)?;
    {
        let mut servers = state.mcp.servers.write().expect("lock");
        if servers.iter().any(|s| s.name == req.name) {
            return Err(ApiError::Conflict(format!("'{}' already exists", req.name)));
        }
        servers.push(ServerConfig {
            name: req.name.clone(),
            url,
        });
        state.mcp.save(&servers)?;
    }
    state.mcp.rebuild();
    Ok(overview(State(state)).await)
}

fn url_ok(raw: &str) -> Result<String, ApiError> {
    let u = raw.trim();
    let loopback = u.starts_with("http://127.0.0.1") || u.starts_with("http://localhost");
    if !(u.starts_with("https://") || loopback) {
        return Err(ApiError::BadRequest(
            "the server URL must start with https:// (plain http only on this machine)".into(),
        ));
    }
    Ok(u.to_string())
}

pub(crate) async fn remove_server(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<McpOverview>, ApiError> {
    state.mcp.server(&name)?;
    {
        let mut servers = state.mcp.servers.write().expect("lock");
        servers.retain(|s| s.name != name);
        state.mcp.save(&servers)?;
    }
    state.mcp.oauth.sign_out(&name);
    let mut set = always_allowed(&state.store);
    set.retain(|k| !k.starts_with(&format!("{name}/")));
    set_always_allowed(&state.store, &set)?;
    state.mcp.rebuild();
    Ok(overview(State(state)).await)
}

/// `POST /v1/mcp/servers/{name}/login`: starts the OAuth sign-in. Open `authorize_url` in a
/// browser; the daemon finishes the login in the background (5 minutes).
#[derive(Deserialize, Default)]
pub(crate) struct LoginRequest {
    /// Open the sign-in page in the default browser (the desktop app cannot open tabs).
    #[serde(default)]
    open: bool,
}

fn open_in_browser(url: &str) {
    // Only web pages: the URL comes from the server's metadata.
    if !url.starts_with("https://") {
        return;
    }
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut cmd = std::process::Command::new("xdg-open");
    let _ = cmd.arg(url).spawn();
}

pub(crate) async fn login(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    body: Option<Json<LoginRequest>>,
) -> Result<Json<LoginResponse>, ApiError> {
    let server = state.mcp.server(&name)?;
    let flow = anvil_mcp::begin_login(&state.mcp.oauth, &server.name, &server.url)
        .await
        .map_err(|e| ApiError::BadRequest(format!("cannot start the sign-in: {e}")))?;
    let authorize_url = flow.authorize_url.clone();
    if body.is_some_and(|b| b.open) {
        open_in_browser(&authorize_url);
    }
    let hub = state.mcp.clone();
    tokio::spawn(async move {
        match flow.finish().await {
            Ok(()) => hub.rebuild(),
            Err(e) => tracing::warn!(server = %name, error = %e, "MCP sign-in failed"),
        }
    });
    Ok(Json(LoginResponse { authorize_url }))
}

pub(crate) async fn logout(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<McpOverview>, ApiError> {
    state.mcp.server(&name)?;
    state.mcp.oauth.sign_out(&name);
    state.mcp.rebuild();
    Ok(overview(State(state)).await)
}

#[derive(Deserialize)]
pub(crate) struct ToolKey {
    tool: String,
}

/// `POST /v1/mcp/always-allowed/remove {tool}`: ask again for this tool.
pub(crate) async fn forget(
    State(state): State<AppState>,
    Json(req): Json<ToolKey>,
) -> Result<Json<McpOverview>, ApiError> {
    let mut set = always_allowed(&state.store);
    set.remove(&req.tool);
    set_always_allowed(&state.store, &set)?;
    Ok(overview(State(state)).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: &str, args: Value) -> ToolDescriptor {
        ToolDescriptor {
            server: "atlassian".into(),
            tool: tool.into(),
            read_only: None,
            arguments: args,
        }
    }

    #[tokio::test]
    async fn the_reserved_server_name_anvil_is_rejected_with_400() {
        let data = tempfile::tempdir().unwrap();
        let extra = tempfile::tempdir().unwrap();
        let state = crate::test_support::state_with(data.path(), extra.path());
        let (base, http, _) = crate::test_support::serve(&state).await;
        let add = |name: &str| {
            http.post(format!("{base}/v1/mcp/servers"))
                .json(&json!({ "name": name, "url": "http://127.0.0.1:9/mcp" }))
                .send()
        };
        assert_eq!(add("anvil").await.unwrap().status(), 400);
        assert_eq!(add("other").await.unwrap().status(), 200);
    }
    #[test]
    fn dispatch_tools_are_allowed_per_operation() {
        assert_eq!(
            tool_key(&call("getIssue", json!({ "name": "x" }))),
            "atlassian/getIssue"
        );
        assert_eq!(
            tool_key(&call(
                "executeWrite",
                json!({ "name": "addCommentToJiraIssue" })
            )),
            "atlassian/executeWrite:addCommentToJiraIssue"
        );
        assert_eq!(
            tool_key(&call("executeRead", json!({}))),
            "atlassian/executeRead"
        );
    }
}
