use serde_json::json;

use super::*;
use crate::test_support::{client_with, make_token, serve, state_with};

#[test]
fn base_url_validation_table() {
    let ok = |u: &str, plain: bool| validate_base_url(u, plain).unwrap();
    assert_eq!(
        ok("https://box.example:7700", false),
        "https://box.example:7700"
    );
    assert_eq!(ok("https://box.example/", false), "https://box.example");
    assert_eq!(ok("http://127.0.0.1:7700", false), "http://127.0.0.1:7700");
    assert_eq!(ok("http://localhost:7700", false), "http://localhost:7700");
    assert_eq!(ok("http://[::1]:7700", false), "http://[::1]:7700");
    assert_eq!(ok("http://10.0.0.5:7700", true), "http://10.0.0.5:7700");
    for bad in [
        "http://10.0.0.5:7700",
        "https://user:pw@box.example",
        "https://user@box.example",
        "https://box.example/api",
        "https://box.example/?a=1",
        "https://box.example/#x",
        "https://",
        "ftp://box.example",
        "not a url",
        "",
    ] {
        assert!(validate_base_url(bad, false).is_err(), "{bad}");
    }
}

struct Rig {
    base: String,
    admin: reqwest::Client,
    state: crate::AppState,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn rig() -> Rig {
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let state = state_with(data.path(), extra.path());
    let (base, admin, _) = serve(&state).await;
    Rig {
        base,
        admin,
        state,
        _dirs: (data, extra),
    }
}

const TOKEN: &str = "fleet-secret-token-0123456789abcdef";

fn body(name: &str, url: &str) -> serde_json::Value {
    json!({"name": name, "base_url": url, "token": TOKEN})
}

impl Rig {
    async fn add(&self, b: serde_json::Value) -> reqwest::Response {
        self.admin
            .post(format!("{}/v1/fleet/instances", self.base))
            .json(&b)
            .send()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn crud_validates_and_never_echoes_the_token() {
    let r = rig().await;
    let created = r.add(body("box", "https://box.example:7700")).await;
    assert_eq!(created.status(), 201);
    let text = created.text().await.unwrap();
    assert!(!text.contains(TOKEN));
    let made: serde_json::Value = serde_json::from_str(&text).unwrap();
    let id = made["id"].as_str().unwrap().to_string();

    assert_eq!(
        r.add(body("box", "https://other.example")).await.status(),
        409
    );
    assert_eq!(r.add(body("", "https://x.example")).await.status(), 400);
    assert_eq!(
        r.add(body(&"n".repeat(65), "https://x.example"))
            .await
            .status(),
        400
    );
    assert_eq!(r.add(body("p", "http://10.0.0.5:7700")).await.status(), 400);
    for token in ["short", &"x".repeat(257), "has space in it 123456"] {
        let mut b = body("t", "https://x.example");
        b["token"] = json!(token);
        assert_eq!(r.add(b).await.status(), 400, "{token}");
    }
    let mut b = body("c", "https://x.example");
    b["ca_pem"] = json!("not a certificate");
    assert_eq!(r.add(b).await.status(), 400);
    let mut b = body("c", "https://x.example");
    b["ca_pem"] = json!("A".repeat(17 * 1024));
    assert_eq!(r.add(b).await.status(), 400);

    let list = r
        .admin
        .get(format!("{}/v1/fleet/instances", r.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(list.contains("box.example") && !list.contains(TOKEN));

    // token file: owner-only, survives a restart, and delete removes the entry
    let file = r.state.data_dir.join(TOKEN_FILE);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        FleetTokens::new(&r.state.data_dir).get(&id).as_deref(),
        Some(TOKEN)
    );
    let del = r
        .admin
        .delete(format!("{}/v1/fleet/instances/{id}", r.base))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 204);
    assert_eq!(FleetTokens::new(&r.state.data_dir).get(&id), None);
    assert!(!std::fs::read_to_string(&file).unwrap().contains(TOKEN));
}

#[tokio::test]
async fn a_valid_ca_pem_is_accepted() {
    let r = rig().await;
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let mut b = body("tls", "https://localhost:7700");
    b["ca_pem"] = json!(cert.cert.pem());
    assert_eq!(r.add(b).await.status(), 201);
}

#[tokio::test]
async fn viewer_is_refused_on_every_fleet_route() {
    let r = rig().await;
    let viewer = client_with(&make_token(&r.state, anvil_protocol::TokenScope::Viewer));
    for (m, p) in [
        ("GET", "/v1/fleet/instances"),
        ("POST", "/v1/fleet/instances"),
        ("DELETE", "/v1/fleet/instances/x"),
        ("GET", "/v1/fleet/instances/x/status"),
        ("GET", "/v1/fleet/x/proxy/v1/health"),
        ("POST", "/v1/fleet/x/proxy/v1/approvals/y/resolve"),
    ] {
        let method = reqwest::Method::from_bytes(m.as_bytes()).unwrap();
        let s = viewer
            .request(method, format!("{}{p}", r.base))
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(s, 403, "{m} {p}");
    }
}

#[tokio::test]
async fn status_of_a_down_remote_is_200_with_reachable_false() {
    let r = rig().await;
    // a port nothing listens on
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let id = r
        .add(body("down", &url))
        .await
        .json::<serde_json::Value>()
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let st: anvil_protocol::FleetStatus = r
        .admin
        .get(format!("{}/v1/fleet/instances/{id}/status", r.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!st.reachable);
    assert!(st.error.is_some());
    assert!(!serde_json::to_string(&st).unwrap().contains(TOKEN));
}
