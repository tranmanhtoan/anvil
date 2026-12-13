//! Gateway against a fake MCP + OAuth server: sign-in (discovery, registration, PKCE, loopback),
//! tool listing, per-call authorization, token refresh after a 401.
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use anvil_mcp::{
    Authorizer, CallContext, Gateway, OAuthStore, ToolDescriptor, Upstream, begin_login,
};
use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use serde_json::{Value, json};

#[derive(Clone)]
struct Fake {
    base: Arc<Mutex<String>>,
    /// While set, the access token `tok1` is refused (as if it expired early).
    revoked: Arc<AtomicBool>,
    refreshes: Arc<Mutex<u32>>,
}

async fn resource_meta(State(f): State<Fake>) -> Json<Value> {
    let base = f.base.lock().unwrap().clone();
    Json(
        json!({ "authorization_servers": [format!("{base}/as")], "scopes_supported": ["read", "write"] }),
    )
}

async fn as_meta(State(f): State<Fake>) -> Json<Value> {
    let base = f.base.lock().unwrap().clone();
    Json(json!({
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
    }))
}

async fn register(Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["token_endpoint_auth_method"], "none");
    Json(json!({ "client_id": "cid" }))
}

async fn token(
    State(f): State<Fake>,
    Form(form): Form<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    match form["grant_type"].as_str() {
        "authorization_code" => {
            assert_eq!(form["code"], "the-code");
            assert!(form["code_verifier"].len() >= 43);
            Json(json!({ "access_token": "tok1", "refresh_token": "ref1", "expires_in": 3600 }))
        }
        _ => {
            assert_eq!(form["refresh_token"], "ref1");
            *f.refreshes.lock().unwrap() += 1;
            f.revoked.store(false, Ordering::SeqCst);
            Json(json!({ "access_token": "tok2", "expires_in": 3600 }))
        }
    }
}

async fn mcp(State(f): State<Fake>, headers: HeaderMap, Json(msg): Json<Value>) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let ok = auth == "Bearer tok2" || (auth == "Bearer tok1" && !f.revoked.load(Ordering::SeqCst));
    if !ok {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = msg["id"].clone();
    match msg["method"].as_str().unwrap() {
        "initialize" => (
            [("mcp-session-id", "s1")],
            Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2025-06-18", "capabilities": {} } })),
        )
            .into_response(),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        "tools/list" => Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [
            { "name": "getIssue", "inputSchema": { "type": "object" }, "annotations": { "readOnlyHint": true } },
            { "name": "addComment", "inputSchema": { "type": "object" } },
        ] } }))
        .into_response(),
        "tools/call" => {
            assert_eq!(headers.get("mcp-session-id").unwrap(), "s1");
            let body = json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [
                { "type": "text", "text": format!("{} {}", msg["params"]["name"].as_str().unwrap(), msg["params"]["arguments"]) }
            ] } });
            ([(header::CONTENT_TYPE, "text/event-stream")], format!("event: message\ndata: {body}\n\n")).into_response()
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn start() -> (Fake, String) {
    let fake = Fake {
        base: Arc::default(),
        revoked: Arc::default(),
        refreshes: Arc::default(),
    };
    let app = Router::new()
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(resource_meta),
        )
        .route("/.well-known/oauth-authorization-server/as", get(as_meta))
        .route("/register", post(register))
        .route("/token", post(token))
        .route("/mcp", post(mcp))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    *fake.base.lock().unwrap() = base.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (fake, base)
}

#[derive(Default)]
struct Recorder {
    seen: Mutex<Vec<(String, Option<bool>)>>,
}

#[async_trait]
impl Authorizer for Recorder {
    async fn authorize(&self, _ctx: &CallContext, call: &ToolDescriptor) -> Result<(), String> {
        self.seen
            .lock()
            .unwrap()
            .push((call.tool.clone(), call.read_only));
        if call.tool == "addComment" {
            Err("not today".into())
        } else {
            Ok(())
        }
    }
}

/// Plays the browser: follows the authorize URL's redirect with a code.
async fn approve_in_browser(authorize_url: &str) {
    let u = url::Url::parse(authorize_url).unwrap();
    let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["scope"], "read write");
    assert_eq!(q["client_id"], "cid");
    let cb = format!("{}?code=the-code&state={}", q["redirect_uri"], q["state"]);
    let body = reqwest::get(cb).await.unwrap().text().await.unwrap();
    assert!(body.contains("Signed in"));
}

async fn signed_in_gateway(dir: &std::path::Path) -> (Fake, Gateway) {
    let (fake, base) = start().await;
    let store = OAuthStore::new(dir);
    let url = format!("{base}/mcp");
    let flow = begin_login(&store, "jira", &url).await.unwrap();
    let authorize_url = flow.authorize_url.clone();
    let done = tokio::spawn(flow.finish());
    approve_in_browser(&authorize_url).await;
    done.await.unwrap().unwrap();
    assert!(store.is_signed_in("jira"));
    let up = Arc::new(Upstream::new("jira", &url, store.source("jira")));
    (fake, Gateway::new(vec![up]))
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

#[tokio::test]
async fn lists_prefixed_sorted_tools_and_asks_before_every_call() {
    let dir = tempfile::tempdir().unwrap();
    let (_fake, gw) = signed_in_gateway(dir.path()).await;
    let ctx = CallContext {
        session_id: "s".into(),
    };
    let auth = Recorder::default();

    let init = gw
        .handle(
            &ctx,
            &auth,
            rpc(1, "initialize", json!({ "protocolVersion": "2025-03-26" })),
        )
        .await
        .unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert!(
        gw.handle(
            &ctx,
            &auth,
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )
        .await
        .is_none()
    );

    let list = gw
        .handle(&ctx, &auth, rpc(2, "tools/list", json!({})))
        .await
        .unwrap();
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["jira__addComment", "jira__getIssue"]);

    let ok = gw
        .handle(
            &ctx,
            &auth,
            rpc(
                3,
                "tools/call",
                json!({ "name": "jira__getIssue", "arguments": { "key": "A-1" } }),
            ),
        )
        .await
        .unwrap();
    assert!(
        ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("getIssue"),
        "{ok}"
    );

    let denied = gw
        .handle(
            &ctx,
            &auth,
            rpc(
                4,
                "tools/call",
                json!({ "name": "jira__addComment", "arguments": {} }),
            ),
        )
        .await
        .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    assert!(
        denied["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Denied: not today")
    );

    let unknown = gw
        .handle(&ctx, &auth, rpc(5, "tools/call", json!({ "name": "nope" })))
        .await
        .unwrap();
    assert_eq!(unknown["result"]["isError"], true);

    assert_eq!(
        *auth.seen.lock().unwrap(),
        [
            ("getIssue".to_string(), Some(true)),
            ("addComment".to_string(), None)
        ]
    );
}

#[tokio::test]
async fn refreshes_the_token_once_after_a_401() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, gw) = signed_in_gateway(dir.path()).await;
    let ctx = CallContext {
        session_id: "s".into(),
    };
    let auth = Recorder::default();
    let first = gw
        .handle(
            &ctx,
            &auth,
            rpc(
                1,
                "tools/call",
                json!({ "name": "jira__getIssue", "arguments": {} }),
            ),
        )
        .await
        .unwrap();
    assert!(first["result"]["isError"].is_null());
    fake.revoked.store(true, Ordering::SeqCst);
    let again = gw
        .handle(
            &ctx,
            &auth,
            rpc(
                2,
                "tools/call",
                json!({ "name": "jira__getIssue", "arguments": {} }),
            ),
        )
        .await
        .unwrap();
    assert!(again["result"]["isError"].is_null(), "{again}");
    assert_eq!(*fake.refreshes.lock().unwrap(), 1);
}

#[tokio::test]
async fn a_signed_out_server_contributes_no_tools() {
    let (_fake, base) = start().await;
    let dir = tempfile::tempdir().unwrap();
    let store = OAuthStore::new(dir.path());
    let up = Arc::new(Upstream::new(
        "jira",
        &format!("{base}/mcp"),
        store.source("jira"),
    ));
    let gw = Gateway::new(vec![up]);
    assert!(gw.tools().await.is_empty());
}
