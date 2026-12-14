use std::net::SocketAddr;

use axum::extract::connect_info::MockConnectInfo;

use crate::test_support::state_with;

struct Rig {
    base: String,
    dirs: (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir),
}

async fn rig_with(
    peer: Option<SocketAddr>,
    trust_unknown: bool,
    ui: bool,
) -> (Rig, crate::AppState) {
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let dist = root.path().join("dist");
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(dist.join("index.html"), "<html>anvil-ui</html>").unwrap();
    std::fs::write(dist.join("assets/app.js"), "console.log(1)").unwrap();
    std::fs::write(root.path().join("secret.txt"), "outside-the-ui-dir").unwrap();
    let mut state = state_with(data.path(), extra.path());
    state.trust_unknown_peer = trust_unknown;
    if ui {
        state.ui_dir = Some(std::sync::Arc::new(dist));
    }
    let app = crate::build_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    match peer {
        Some(p) => {
            let app = app.layer(MockConnectInfo(p));
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        }
        None if !trust_unknown => {
            let app = app.into_make_service_with_connect_info::<SocketAddr>();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        }
        None => {
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        }
    }
    (
        Rig {
            base,
            dirs: (data, extra, root),
        },
        state,
    )
}

async fn raw_get(base: &str, target: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let addr: SocketAddr = base.trim_start_matches("http://").parse().unwrap();
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {target} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let out = String::from_utf8_lossy(&out).to_string();
    let code = out.split_whitespace().nth(1).unwrap().parse().unwrap();
    (code, out)
}

#[tokio::test]
async fn static_ui_needs_no_token_and_the_api_still_does() {
    let (r, _s) = rig_with(None, true, true).await;
    let c = reqwest::Client::new();
    for p in ["/", "/today", "/some/spa/route"] {
        let resp = c.get(format!("{}{p}", r.base)).send().await.unwrap();
        assert_eq!(resp.status(), 200, "{p}");
        assert!(resp.text().await.unwrap().contains("anvil-ui"), "{p}");
    }
    let js = c
        .get(format!("{}/assets/app.js", r.base))
        .send()
        .await
        .unwrap();
    assert_eq!(js.text().await.unwrap(), "console.log(1)");
    assert_eq!(
        c.get(format!("{}/v1/sessions", r.base))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    // unknown API paths are not answered with index.html
    for p in ["/v1/nope", "/v1", "/mcp"] {
        let resp = c.get(format!("{}{p}", r.base)).send().await.unwrap();
        assert_eq!(resp.status(), 404, "{p}");
        assert!(!resp.text().await.unwrap().contains("anvil-ui"));
    }
    // non-GET methods outside /v1 get no file
    assert_eq!(
        c.post(format!("{}/", r.base))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let _ = &r.dirs;
}

#[tokio::test]
async fn static_route_never_leaves_the_ui_dir() {
    let (r, _s) = rig_with(None, true, true).await;
    for target in [
        "/..%2f..%2fsecret.txt",
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/assets/..%2f..%2fsecret.txt",
        "/..%5csecret.txt",
    ] {
        let (_, body) = raw_get(&r.base, target).await;
        assert!(
            !body.contains("outside-the-ui-dir"),
            "{target} leaked: {body}"
        );
    }
}

#[tokio::test]
async fn without_ui_dir_unknown_paths_need_a_token_as_in_phase1() {
    let (r, _s) = rig_with(None, true, false).await;
    let resp = reqwest::get(format!("{}/", r.base)).await.unwrap();
    assert_eq!(resp.status(), 401);
}

const KEY: &str = "k0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn mcp_gateway_answers_loopback_peers_only() {
    let post = |base: String| async move {
        reqwest::Client::new()
            .post(format!("{base}/mcp/{KEY}"))
            .body("not json")
            .send()
            .await
            .unwrap()
            .status()
    };
    // loopback peer through real connect info: the key is known, the body is bad -> 400
    let (r, s) = rig_with(None, false, false).await;
    s.mcp.insert_test_turn(KEY, "s1");
    assert_eq!(post(r.base.clone()).await, 400);
    let unknown = reqwest::Client::new()
        .post(format!("{}/mcp/unknown-key", r.base))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), 404);
    // a non-loopback peer gets 404 even with a valid key
    let (r, s) = rig_with(Some("192.0.2.10:5555".parse().unwrap()), false, false).await;
    s.mcp.insert_test_turn(KEY, "s1");
    assert_eq!(post(r.base.clone()).await, 404);
    let get = reqwest::get(format!("{}/mcp/{KEY}", r.base)).await.unwrap();
    assert_eq!(get.status(), 404);
    // a server without connect info and no trust flag fails closed
    let (r, s) = rig_with(None, true, false).await;
    s.mcp.insert_test_turn(KEY, "s1");
    assert_eq!(post(r.base.clone()).await, 400);
}

#[tokio::test]
async fn unknown_peer_without_trust_is_refused() {
    // `axum::serve` without connect info, and the flag off: the guard has no peer to trust.
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let mut state = state_with(data.path(), extra.path());
    state.trust_unknown_peer = false;
    state.mcp.insert_test_turn(KEY, "s1");
    let app = crate::build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let s = reqwest::Client::new()
        .post(format!("{base}/mcp/{KEY}"))
        .body("x")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(s, 404);
}
