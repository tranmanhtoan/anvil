//! The daemon's MCP gateway against a fake upstream server: per-turn keys, an approval for
//! every call, "always allow", browser requests refused.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use anvil_daemon::{AppState, build_router};
use anvil_protocol::{AutonomyTier, ResolveApprovalRequest};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{Value, json};

async fn upstream(
    State(calls): State<Arc<AtomicU32>>,
    headers: HeaderMap,
    Json(msg): Json<Value>,
) -> Response {
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        != Some("Bearer tok")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = msg["id"].clone();
    let result = match msg["method"].as_str().unwrap() {
        "initialize" => json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" => json!({ "tools": [
            { "name": "getIssue", "inputSchema": { "type": "object" }, "annotations": { "readOnlyHint": true } },
            { "name": "addComment", "inputSchema": { "type": "object" } }
        ] }),
        "tools/call" => {
            calls.fetch_add(1, Ordering::SeqCst);
            json!({ "content": [{ "type": "text", "text": format!("did {}", msg["params"]["name"]) }] })
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

fn init_git_repo(dir: &Path) {
    for args in [
        &["init", "-q", "-b", "main"][..],
        &[
            "-c",
            "user.email=a@b",
            "-c",
            "user.name=a",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(dir)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
}

fn client(token: &str) -> reqwest::Client {
    let mut h = reqwest::header::HeaderMap::new();
    h.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    reqwest::Client::builder()
        .default_headers(h)
        .build()
        .unwrap()
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

#[tokio::test]
async fn every_gateway_call_waits_for_approval_unless_always_allowed() {
    let calls = Arc::new(AtomicU32::new(0));
    let up = axum::Router::new()
        .route("/mcp", post(upstream))
        .with_state(calls.clone());
    let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_url = format!("http://{}/mcp", up_listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(up_listener, up).await.unwrap() });

    let data = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_git_repo(repo.path());
    // A server that is already signed in (what a finished OAuth login leaves behind).
    let mcp_dir = data.path().join("mcp");
    std::fs::create_dir_all(mcp_dir.join("tokens")).unwrap();
    std::fs::write(
        mcp_dir.join("servers.json"),
        json!([{ "name": "jira", "url": up_url }]).to_string(),
    )
    .unwrap();
    std::fs::write(
        mcp_dir.join("tokens/jira.json"),
        json!({ "client_id": "c", "token_endpoint": "http://127.0.0.1:1/t", "resource": up_url,
                "access_token": "tok", "refresh_token": null, "expires_at": 0 })
        .to_string(),
    )
    .unwrap();

    let adapters = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
    let state = AppState::new(data.path(), &adapters).unwrap();
    let token = state.token.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    state.mcp.set_base_url(base.clone());
    let hub = state.mcp.clone();
    let store = state.store.clone();
    // As `anvild` serves: with the peer address, which the `/mcp/{key}` loopback guard reads.
    let app = build_router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let api = client(&token);

    let overview: Value = api
        .get(format!("{base}/v1/mcp"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(overview["servers"][0]["signed_in"], true);

    let project = store
        .create_project("p", repo.path().to_string_lossy().to_string(), "main")
        .unwrap();
    let session = store
        .create_session(
            &project.id,
            None,
            "mock",
            "wt",
            &repo.path().to_string_lossy(),
            AutonomyTier::High,
            None,
        )
        .unwrap();
    let turn = hub
        .open_turn(&session.id, AutonomyTier::High, repo.path().to_path_buf())
        .unwrap();
    let engine = reqwest::Client::new();
    let send = |body: Value| engine.post(&turn.url).json(&body).send();

    // Browsers cannot reach it, and a wrong key finds nothing.
    let from_page = engine
        .post(&turn.url)
        .header("origin", "http://evil.test")
        .json(&rpc(1, "ping", json!({})))
        .send()
        .await
        .unwrap();
    assert_eq!(from_page.status(), StatusCode::FORBIDDEN);
    let wrong = engine
        .post(format!("{base}/mcp/nope"))
        .json(&rpc(1, "ping", json!({})))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::NOT_FOUND);

    let list: Value = send(rpc(1, "tools/list", json!({})))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["jira__addComment", "jira__getIssue"]);

    // Even a read-only tool at the `high` tier waits for a person.
    let pending_call = tokio::spawn(send(rpc(
        2,
        "tools/call",
        json!({ "name": "jira__getIssue", "arguments": { "key": "A-1" } }),
    )));
    let approval = loop {
        let list: anvil_protocol::ApprovalsResponse = api
            .get(format!("{base}/v1/approvals"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(a) = list
            .approvals
            .into_iter()
            .find(|a| a.status == anvil_protocol::ApprovalStatus::Pending)
        {
            break a;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!(approval.category, "mcp");
    assert_eq!(approval.tool_name, "jira/getIssue");
    assert!(approval.subject.contains("A-1"), "{}", approval.subject);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "nothing ran before the approval"
    );
    let ok = api
        .post(format!("{base}/v1/approvals/{}/resolve", approval.id))
        .json(&ResolveApprovalRequest {
            approve: true,
            note: None,
            remember: true,
        })
        .send()
        .await
        .unwrap();
    assert!(ok.status().is_success());
    let done: Value = pending_call.await.unwrap().unwrap().json().await.unwrap();
    assert!(
        done["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("getIssue"),
        "{done}"
    );

    // Allowed for good: the next call runs without asking.
    let again: Value = send(rpc(
        3,
        "tools/call",
        json!({ "name": "jira__getIssue", "arguments": {} }),
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert!(again["result"]["isError"].is_null(), "{again}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Another tool still asks; deny it.
    let denied_call = tokio::spawn(send(rpc(
        4,
        "tools/call",
        json!({ "name": "jira__addComment", "arguments": {} }),
    )));
    let approval = loop {
        let list: anvil_protocol::ApprovalsResponse = api
            .get(format!("{base}/v1/approvals"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(a) = list
            .approvals
            .into_iter()
            .find(|a| a.status == anvil_protocol::ApprovalStatus::Pending)
        {
            break a;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert!(approval.subject.contains("may change data"));
    api.post(format!("{base}/v1/approvals/{}/resolve", approval.id))
        .json(&ResolveApprovalRequest {
            approve: false,
            note: None,
            remember: false,
        })
        .send()
        .await
        .unwrap();
    let denied: Value = denied_call.await.unwrap().unwrap().json().await.unwrap();
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let overview: Value = api
        .get(format!("{base}/v1/mcp"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(overview["always_allowed"], json!(["jira/getIssue"]));
    let forgot: Value = api
        .post(format!("{base}/v1/mcp/always-allowed/remove"))
        .json(&json!({ "tool": "jira/getIssue" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(forgot["always_allowed"], json!([]));

    // The key dies with the turn.
    let url = turn.url.clone();
    drop(turn);
    let after = engine
        .post(&url)
        .json(&rpc(5, "ping", json!({})))
        .send()
        .await
        .unwrap();
    assert_eq!(after.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn servers_need_a_safe_name_and_an_https_url() {
    let data = tempfile::tempdir().unwrap();
    let adapters = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
    let state = AppState::new(data.path(), &adapters).unwrap();
    let token = state.token.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, build_router(state)).await.unwrap() });
    let api = client(&token);
    let add = |body: Value| {
        api.post(format!("{base}/v1/mcp/servers"))
            .json(&body)
            .send()
    };
    assert_eq!(
        add(json!({ "name": "a__b", "url": "https://x" }))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        add(json!({ "name": "jira", "url": "http://example.com" }))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let ok: Value = add(json!({ "name": "atlassian", "url": "https://mcp.atlassian.com/v2/mcp" }))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok["servers"][0]["signed_in"], false);
    assert_eq!(
        add(json!({ "name": "atlassian", "url": "https://x" }))
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    // Survives a restart.
    assert!(data.path().join("mcp/servers.json").exists());
    let removed: Value = api
        .delete(format!("{base}/v1/mcp/servers/atlassian"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(removed["servers"], json!([]));
}
