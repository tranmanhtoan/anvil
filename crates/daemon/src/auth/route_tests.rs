use anvil_protocol::TokenScope;
use axum::http::Method;
use reqwest::StatusCode;
use serde_json::json;

use super::*;
use crate::test_support::{client_with, make_token, serve, state_with, write_mock_manifest};

struct Rig {
    base: String,
    admin: reqwest::Client,
    viewer: reqwest::Client,
    anon: reqwest::Client,
    state: AppState,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn rig() -> Rig {
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    write_mock_manifest(extra.path(), "mock-a", "vendor-a");
    let state = state_with(data.path(), extra.path());
    let (base, admin, anon) = serve(&state).await;
    let viewer = client_with(&make_token(&state, TokenScope::Viewer));
    Rig {
        base,
        admin,
        viewer,
        anon,
        state,
        _dirs: (data, extra),
    }
}

async fn status(c: &reqwest::Client, method: reqwest::Method, url: String) -> StatusCode {
    c.request(method, url).send().await.unwrap().status()
}

#[tokio::test]
async fn viewer_reads_allowlisted_routes_and_is_refused_everything_else() {
    let r = rig().await;
    let get = |p: &str| (reqwest::Method::GET, format!("{}{p}", r.base));
    for p in [
        "/v1/sessions",
        "/v1/projects",
        "/v1/adapters",
        "/v1/approvals",
        "/v1/state",
        "/v1/team/engines",
        "/v1/device",
        "/v1/auth/whoami",
        "/v1/current?root=/nonexistent",
    ] {
        let (m, u) = get(p);
        assert_eq!(status(&r.viewer, m, u).await, 200, "viewer GET {p}");
    }
    // `/v1/specs` needs a project id; getting past the gate means anything but 401/403.
    let specs = status(
        &r.viewer,
        reqwest::Method::GET,
        format!("{}/v1/specs", r.base),
    )
    .await;
    assert!(
        specs != 401 && specs != 403,
        "viewer GET /v1/specs gave {specs}"
    );
    for (m, p) in [
        ("POST", "/v1/approvals/x/resolve"),
        ("POST", "/v1/sessions/x/rewind"),
        ("POST", "/v1/sessions/x/apply"),
        ("GET", "/v1/mcp"),
        ("GET", "/v1/preflight"),
        ("GET", "/v1/adapters/health"),
        ("GET", "/v1/auth/tokens"),
        ("GET", "/v1/sessions/x/terminal"),
        ("POST", "/v1/ask"),
        ("POST", "/v1/route/suggest"),
        ("DELETE", "/v1/team/stats"),
        ("POST", "/v1/sessions"),
        ("POST", "/v1/projects"),
        ("GET", "/v1/fleet/instances"),
        ("GET", "/v1/does-not-exist"),
    ] {
        let method = reqwest::Method::from_bytes(m.as_bytes()).unwrap();
        let u = format!("{}{p}", r.base);
        assert_eq!(status(&r.viewer, method, u).await, 403, "viewer {m} {p}");
    }
    // The admin gets through the same gate.
    assert_eq!(
        status(&r.admin, reqwest::Method::GET, format!("{}/v1/mcp", r.base)).await,
        200
    );
}

#[tokio::test]
async fn adapters_response_has_names_but_no_env_values() {
    let r = rig().await;
    let body = r
        .viewer
        .get(format!("{}/v1/adapters", r.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!body.contains("\"env\""), "{body}");
    assert!(!body.contains(&*r.state.token));
}

#[tokio::test]
async fn whoami_reports_the_scope() {
    let r = rig().await;
    let who = |c: &reqwest::Client| {
        let url = format!("{}/v1/auth/whoami", r.base);
        let c = c.clone();
        async move {
            c.get(url)
                .send()
                .await
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap()
        }
    };
    assert_eq!(who(&r.admin).await, json!({"scope":"admin"}));
    assert_eq!(who(&r.viewer).await, json!({"scope":"viewer"}));
}

#[tokio::test]
async fn the_gate_keys_on_the_route_pattern_not_the_raw_uri() {
    let r = rig().await;
    for p in [
        "/v1/sessions/x%2Frewind",
        "/v1/sessions/./x/rewind",
        "/v1//sessions",
        "/v1/mcp?next=/v1/sessions",
        "/V1/MCP",
    ] {
        let s = status(&r.viewer, reqwest::Method::GET, format!("{}{p}", r.base)).await;
        assert_eq!(s, 403, "viewer GET {p}");
    }
    assert!(!viewer_allowed(Some("/v1/not-in-the-table"), &Method::GET));
    assert!(!viewer_allowed(None, &Method::GET));
    assert!(!viewer_allowed(Some("/v1/sessions"), &Method::POST));
    assert!(viewer_allowed(Some("/v1/sessions"), &Method::GET));
}

#[tokio::test]
async fn revoked_and_unknown_tokens_get_401() {
    let r = rig().await;
    let secret = make_token(&r.state, TokenScope::Viewer);
    let c = client_with(&secret);
    let url = format!("{}/v1/sessions", r.base);
    assert_eq!(status(&c, reqwest::Method::GET, url.clone()).await, 200);
    for t in r.state.store.list_tokens().unwrap() {
        r.state.store.revoke_token(&t.id, 5).unwrap();
    }
    assert_eq!(status(&c, reqwest::Method::GET, url.clone()).await, 401);
    assert_eq!(
        status(&client_with("nope"), reqwest::Method::GET, url).await,
        401
    );
    assert_eq!(
        status(
            &r.anon,
            reqwest::Method::GET,
            format!("{}/v1/sessions", r.base)
        )
        .await,
        401
    );
}

#[tokio::test]
async fn token_routes_return_the_secret_once_and_validate_input() {
    let r = rig().await;
    let create = |body: serde_json::Value| {
        let c = r.admin.clone();
        let url = format!("{}/v1/auth/tokens", r.base);
        async move { c.post(url).json(&body).send().await.unwrap() }
    };
    let ok = create(json!({"label":"phone","scope":"viewer"})).await;
    assert_eq!(ok.status(), 201);
    let made: serde_json::Value = ok.json().await.unwrap();
    let secret = made["token"].as_str().unwrap().to_string();
    assert_eq!(secret.len(), 64);
    // list never shows the secret; the DB holds only its hash
    let list = r
        .admin
        .get(format!("{}/v1/auth/tokens", r.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!list.contains(&secret));
    assert!(list.contains("phone"));
    assert!(
        r.state
            .store
            .resolve_token(&sha256_hex(&secret), 10)
            .unwrap()
            .is_some()
    );
    assert!(r.state.store.resolve_token(&secret, 10).unwrap().is_none());
    // validation
    assert_eq!(
        create(json!({"label":"","scope":"viewer"})).await.status(),
        400
    );
    assert_eq!(
        create(json!({"label":"x".repeat(65),"scope":"viewer"}))
            .await
            .status(),
        400
    );
    assert_eq!(
        create(json!({"label":"a","scope":"root"})).await.status(),
        422
    );
    // revoke is idempotent
    let id = made["id"].as_str().unwrap();
    let del = |id: &str| {
        let c = r.admin.clone();
        let url = format!("{}/v1/auth/tokens/{id}", r.base);
        async move { c.delete(url).send().await.unwrap().status() }
    };
    assert_eq!(del(id).await, 204);
    assert_eq!(del(id).await, 204);
    assert_eq!(
        status(
            &client_with(&secret),
            reqwest::Method::GET,
            format!("{}/v1/sessions", r.base)
        )
        .await,
        401
    );
}

#[tokio::test]
async fn query_token_works_only_for_get_on_streams() {
    let r = rig().await;
    let viewer = make_token(&r.state, TokenScope::Viewer);
    let anon = &r.anon;
    // an SSE endpoint answers 200 with a viewer query token
    let resp = anon
        .get(format!("{}/v1/stream?token={viewer}", r.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    drop(resp);
    let s = |m: reqwest::Method, p: &str| {
        let url = format!("{}{p}?token={viewer}", r.base);
        let c = anon.clone();
        async move { c.request(m, url).send().await.unwrap().status() }
    };
    // a non-stream route ignores the query token
    assert_eq!(s(reqwest::Method::GET, "/v1/sessions").await, 401);
    assert_eq!(s(reqwest::Method::POST, "/v1/sessions/x/rewind").await, 401);
    // a viewer query token on a stream route with a write method is authenticated, then refused
    assert_eq!(s(reqwest::Method::POST, "/v1/logs/stream").await, 403);
    let resp = anon
        .get(format!("{}/v1/logs/stream?token={viewer}", r.base))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[test]
fn constant_time_eq_matches_only_equal_bytes() {
    assert!(constant_time_eq(b"abc", b"abc"));
    assert!(!constant_time_eq(b"abc", b"abd"));
}

#[test]
fn is_loopback_peer_table() {
    let a = |s: &str| Some(s.parse::<std::net::SocketAddr>().unwrap());
    assert!(is_loopback_peer(a("127.0.0.1:5"), false));
    assert!(is_loopback_peer(a("[::1]:5"), false));
    assert!(is_loopback_peer(a("[::ffff:127.0.0.1]:5"), false));
    assert!(!is_loopback_peer(a("192.168.1.9:5"), true));
    assert!(!is_loopback_peer(None, false));
    assert!(is_loopback_peer(None, true));
}

/// Every `.route("…"` literal in `src/*.rs`.
fn registered_patterns() -> std::collections::BTreeSet<String> {
    let re = regex::Regex::new(r#"\.route\(\s*"([^"]+)""#).unwrap();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            out.extend(re.captures_iter(&text).map(|c| c[1].to_string()));
        }
    }
    out
}

#[test]
fn routes_table_matches_the_router_exactly() {
    let registered = registered_patterns();
    let table: std::collections::BTreeSet<String> =
        ROUTES.iter().map(|(p, _)| p.to_string()).collect();
    let missing: Vec<_> = registered.difference(&table).collect();
    let stale: Vec<_> = table.difference(&registered).collect();
    assert!(
        missing.is_empty(),
        "routes missing from ROUTES: {missing:?}"
    );
    assert!(
        stale.is_empty(),
        "ROUTES lists unregistered patterns: {stale:?}"
    );
    assert_eq!(table.len(), ROUTES.len(), "duplicate pattern in ROUTES");
}
