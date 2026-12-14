use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anvil_protocol::{LogLine, ResolveApprovalRequest};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::*;
use crate::test_support::{Fixture, serve, state_with};

fn get(path: &str, query: Option<&str>) -> Result<(String, Vec<(String, String)>), Reject> {
    normalize(path, query)
}

#[test]
fn normalize_rejects_every_traversal_form() {
    for bad in [
        "/v1/%2e%2e/health",
        "/v1/%2E%2E/health",
        "/v1/../v1/health",
        "/v1/./health",
        "//v1/health",
        "/v1//health",
        "/v1/sessions%2fx",
        "/v1/sessions%2Fx",
        "/v1/sessions%5cevents",
        "/v1\\health",
        "/v1/health%00",
        "/v1/%252e%252e/health",
        "/v1/health/",
        "/v1/%ff/events",
        "/v1/%zz",
        "/v1/%4",
        "/etc/passwd",
        "/health",
        "v1/health",
        "",
        "/v1",
    ] {
        assert!(
            matches!(get(bad, None), Err(Reject::Forbidden(_))),
            "{bad:?} should be forbidden"
        );
    }
    assert_eq!(get("/v1/health", None).unwrap().0, "/v1/health");
    assert_eq!(
        get("/v1/sessions/ab-1_x/events", None).unwrap().0,
        "/v1/sessions/ab-1_x/events"
    );
}

#[test]
fn allowlist_matches_methods_and_single_safe_segments() {
    let g = Method::GET;
    let p = Method::POST;
    assert!(allowed(&g, "/v1/health"));
    assert!(allowed(&g, "/v1/sessions/abc-1_2/diff"));
    assert!(allowed(&g, "/v1/projects/p1/knowledge/audit"));
    assert!(allowed(&p, "/v1/approvals/a1/resolve"));
    assert!(allowed(&p, "/v1/sessions/s1/rewind"));
    assert!(allowed(&g, "/v1/stream"));
    assert!(!allowed(&p, "/v1/health"));
    assert!(!allowed(&g, "/v1/approvals/a1/resolve"));
    assert!(!allowed(&g, "/v1/sessions/./events"));
    assert!(!allowed(&g, "/v1/sessions/../events"));
    assert!(!allowed(&g, "/v1/sessions/a.b/events"));
    assert!(!allowed(&g, "/v1/sessions/a%b/events"));
    assert!(!allowed(&g, "/v1/sessions/a b/events"));
    assert!(!allowed(&g, "/v1/sessions//events"));
    assert!(!allowed(&g, "/v1/sessions/s1/apply"));
    assert!(!allowed(&Method::DELETE, "/v1/sessions"));
    assert!(!allowed(&g, "/v1/auth/tokens"));
    assert!(!allowed(&g, "/v1/mcp"));
}

#[test]
fn query_keeps_level_limit_since_and_drops_the_rest() {
    let q = |s: &str| get("/v1/logs/stream", Some(s));
    let kept = q("token=SECRET&level=warn&limit=50&since=123&x=1")
        .unwrap()
        .1;
    assert_eq!(
        kept,
        vec![
            ("level".to_string(), "warn".to_string()),
            ("limit".to_string(), "50".to_string()),
            ("since".to_string(), "123".to_string())
        ]
    );
    assert!(q("token=SECRET").unwrap().1.is_empty());
    for bad in [
        "limit=201",
        "limit=abc",
        "limit=-1",
        "level=debug",
        "since=x",
        "limit=%zz",
    ] {
        assert!(matches!(q(bad), Err(Reject::BadRequest(_))), "{bad}");
    }
}

// ---- integration: a second in-process anvild as the remote ----

/// `(uri, authorization, cookie)` of one request the remote received.
type SeenRequest = (String, Option<String>, Option<String>);

#[derive(Default)]
struct Seen {
    count: AtomicUsize,
    last: Mutex<Vec<SeenRequest>>,
}

async fn record(State(seen): State<Arc<Seen>>, req: Request, next: Next) -> Response {
    seen.count.fetch_add(1, Ordering::SeqCst);
    {
        let header = |n: &str| -> Option<String> {
            req.headers()
                .get(n)
                .and_then(|v| v.to_str().ok())
                .map(String::from)
        };
        let entry = (
            req.uri().to_string(),
            header("authorization"),
            header("cookie"),
        );
        seen.last.lock().unwrap().push(entry);
    }
    next.run(req).await
}

struct Remote {
    fx: Fixture,
    base: String,
    seen: Arc<Seen>,
}

async fn remote() -> Remote {
    let fx = Fixture::new(&[]);
    let seen = Arc::new(Seen::default());
    let app = crate::build_router(fx.state.clone())
        .layer(middleware::from_fn_with_state(seen.clone(), record));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Remote { fx, base, seen }
}

struct Local {
    base: String,
    admin: reqwest::Client,
    id: String,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn local_with(remote_base: &str, remote_token: &str) -> Local {
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let state = state_with(data.path(), extra.path());
    let (base, admin, _) = serve(&state).await;
    let made: serde_json::Value = admin
        .post(format!("{base}/v1/fleet/instances"))
        .json(&json!({"name":"r","base_url":remote_base,"token":remote_token}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    Local {
        base,
        admin,
        id: made["id"].as_str().unwrap().to_string(),
        _dirs: (data, extra),
    }
}

impl Local {
    fn url(&self, tail: &str) -> String {
        format!("{}/v1/fleet/{}/proxy{tail}", self.base, self.id)
    }

    /// A request line sent exactly as written, with no URL normalization.
    async fn raw(&self, method: &str, target: &str) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let addr: SocketAddr = self.base.trim_start_matches("http://").parse().unwrap();
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let tok = self.admin_token();
        let req = format!(
            "{method} {target} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {tok}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        let out = String::from_utf8_lossy(&out);
        out.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    fn admin_token(&self) -> String {
        std::fs::read_to_string(self._dirs.0.path().join("daemon.token")).unwrap()
    }
}

#[tokio::test]
async fn proxy_does_approve_diff_rewind_and_logs() {
    let r = remote().await;
    let local = local_with(&r.base, &r.fx.state.token).await;
    let session = r.fx.session("mock");
    std::fs::write(
        std::path::Path::new(&session.worktree_path).join("new.txt"),
        "hi\n",
    )
    .unwrap();

    // approve a pending approval
    let broker = r.fx.state.broker.clone();
    let sid = session.id.clone();
    let task = tokio::spawn(async move {
        broker
            .authorize(&anvil_broker::ToolRequest {
                session_id: sid,
                tier: anvil_protocol::AutonomyTier::Low,
                tool_name: "run_command".into(),
                category: anvil_broker::ToolCategory::ShellBuild,
                subject: "cargo build".into(),
                cwd: ".".into(),
                hook_depth: 0,
            })
            .await
            .unwrap()
    });
    let pending = loop {
        let v: serde_json::Value = local
            .admin
            .get(local.url("/v1/approvals?status=pending"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(a) = v["approvals"].as_array().and_then(|a| a.first()) {
            break a["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    let res = local
        .admin
        .post(local.url(&format!("/v1/approvals/{pending}/resolve")))
        .json(&ResolveApprovalRequest {
            approve: true,
            note: None,
            remember: false,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert!(matches!(
        task.await.unwrap(),
        anvil_broker::Verdict::Allowed { .. }
    ));

    // read a diff
    let diff: serde_json::Value = local
        .admin
        .get(local.url(&format!("/v1/sessions/{}/diff", session.id)))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(diff["files"].to_string().contains("new.txt"), "{diff}");

    // rewind
    let init_sha =
        r.fx.state
            .store
            .list_events(&session.id, 0)
            .unwrap()
            .into_iter()
            .find_map(|e| e.shadow_sha)
            .unwrap();
    let rew = local
        .admin
        .post(local.url(&format!("/v1/sessions/{}/rewind", session.id)))
        .json(&json!({ "target_sha": init_sha }))
        .send()
        .await
        .unwrap();
    assert_eq!(rew.status(), 200);
    assert!(
        !std::path::Path::new(&session.worktree_path)
            .join("new.txt")
            .exists()
    );

    // logs stream through
    r.fx.state.logs.push(LogLine {
        ts: 1,
        level: "info".into(),
        target: "t".into(),
        message: "hello-from-remote".into(),
    });
    let mut resp = local
        .admin
        .get(local.url("/v1/logs/stream?level=info"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut text = String::new();
    while !text.contains("hello-from-remote") {
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(5), resp.chunk())
            .await
            .expect("log line in time")
            .unwrap()
            .expect("stream open");
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
}

#[tokio::test]
async fn proxy_replaces_credentials_and_filters_the_query() {
    let r = remote().await;
    let local = local_with(&r.base, &r.fx.state.token).await;
    let resp = local
        .admin
        .get(local.url("/v1/sessions?token=LOCALSECRET&limit=5&evil=1"))
        .header("Cookie", "sid=1")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let (uri, auth, cookie) = r.seen.last.lock().unwrap().last().cloned().unwrap();
    assert!(uri.ends_with("/v1/sessions?limit=5"), "{uri}");
    assert_eq!(
        auth.as_deref(),
        Some(format!("Bearer {}", r.fx.state.token).as_str())
    );
    assert!(cookie.is_none());
    assert!(!uri.contains("LOCALSECRET"));
    let bad = local
        .admin
        .get(local.url("/v1/sessions?limit=999"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn traversal_is_refused_before_any_network_io() {
    let r = remote().await;
    let local = local_with(&r.base, &r.fx.state.token).await;
    // the check cannot pass vacuously: a legal request moves the counter
    let before = r.seen.count.load(Ordering::SeqCst);
    assert_eq!(
        local
            .admin
            .get(local.url("/v1/health"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let legal = r.seen.count.load(Ordering::SeqCst);
    assert_eq!(legal, before + 1);

    let prefix = format!("/v1/fleet/{}/proxy", local.id);
    for tail in [
        "/v1/%2e%2e/v1/health",
        "/v1/../v1/health",
        "/v1/./health",
        "//v1/health",
        "/v1//health",
        "/v1/sessions%2fx/events",
        "/v1/%252e%252e/health",
        "/v1/sessions/x%5cevents",
        "/v1/health%00",
        "/v1/health/",
        "/etc/passwd",
    ] {
        let status = local.raw("GET", &format!("{prefix}{tail}")).await;
        assert_eq!(status, 403, "{tail}");
    }
    // a method the allowlist does not name
    assert_eq!(
        local.raw("DELETE", &format!("{prefix}/v1/sessions")).await,
        403
    );
    assert_eq!(
        r.seen.count.load(Ordering::SeqCst),
        legal,
        "a refused request reached the remote"
    );
}

async fn stub_remote(status: StatusCode, location: bool) -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = axum::Router::new().fallback(move || {
        let h = h.clone();
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            let mut r = (status, "x".repeat(10)).into_response();
            if location {
                r.headers_mut()
                    .insert("location", "/v1/health".parse().unwrap());
            }
            r
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, hits)
}

#[tokio::test]
async fn redirects_are_not_followed_and_remote_statuses_pass_through() {
    let (base, hits) = stub_remote(StatusCode::FOUND, true).await;
    let local = local_with(&base, "stub-token-0123456789abcd").await;
    let resp = local
        .admin
        .get(local.url("/v1/sessions"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 502);
    assert_eq!(
        resp.json::<serde_json::Value>().await.unwrap()["error"],
        "remote redirected"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1, "the redirect was followed");

    let (base, _) = stub_remote(StatusCode::UNAUTHORIZED, false).await;
    let local = local_with(&base, "stub-token-0123456789abcd").await;
    assert_eq!(
        local
            .admin
            .get(local.url("/v1/sessions"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
}

#[tokio::test]
async fn unreachable_and_oversize_remotes_give_502() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let local = local_with(&url, "stub-token-0123456789abcd").await;
    let resp = local
        .admin
        .get(local.url("/v1/sessions"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 502);
    assert_eq!(
        resp.json::<serde_json::Value>().await.unwrap()["error"],
        "remote unreachable"
    );

    let big = axum::Router::new().fallback(|| async { vec![b'a'; 8 * 1024 * 1024 + 1] });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, big).await.unwrap() });
    let local = local_with(&base, "stub-token-0123456789abcd").await;
    assert_eq!(
        local
            .admin
            .get(local.url("/v1/sessions"))
            .send()
            .await
            .unwrap()
            .status(),
        502
    );

    // an oversize POST body is refused locally
    let r = remote().await;
    let local = local_with(&r.base, &r.fx.state.token).await;
    let resp = local
        .admin
        .post(local.url("/v1/approvals/a1/resolve"))
        .body(vec![b'x'; 65 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 413);
    assert_eq!(r.seen.count.load(Ordering::SeqCst), 0);
}
