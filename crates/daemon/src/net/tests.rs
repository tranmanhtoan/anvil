use std::net::SocketAddr;

use super::*;

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

#[test]
fn bind_policy_table() {
    assert_eq!(
        bind_policy(addr("127.0.0.1:7700"), false, false),
        Ok(Scheme::Http)
    );
    assert_eq!(
        bind_policy(addr("[::1]:7700"), false, false),
        Ok(Scheme::Http)
    );
    assert_eq!(
        bind_policy(addr("0.0.0.0:7700"), true, false),
        Ok(Scheme::Https)
    );
    assert_eq!(
        bind_policy(addr("0.0.0.0:7700"), false, true),
        Ok(Scheme::Http)
    );
    let err = bind_policy(addr("0.0.0.0:7700"), false, false).unwrap_err();
    assert_eq!(
        err,
        "refusing to bind 0.0.0.0:7700 without TLS; pass --tls-cert/--tls-key or --allow-insecure-remote"
    );
    assert!(bind_policy(addr("192.168.1.5:7700"), false, false).is_err());
}

#[test]
fn mcp_base_url_derivation() {
    let b = addr("0.0.0.0:7700");
    assert_eq!(
        mcp_base_url(b, Scheme::Http, None).unwrap(),
        "http://127.0.0.1:7700"
    );
    assert_eq!(
        mcp_base_url(b, Scheme::Https, None).unwrap(),
        "https://127.0.0.1:7700"
    );
    assert_eq!(
        mcp_base_url(addr("192.168.1.5:9000"), Scheme::Http, None).unwrap(),
        "http://192.168.1.5:9000"
    );
    assert_eq!(
        mcp_base_url(b, Scheme::Https, Some("https://anvil.example/")).unwrap(),
        "https://anvil.example"
    );
    assert!(mcp_base_url(b, Scheme::Http, Some("not a url")).is_err());
    assert!(mcp_base_url(b, Scheme::Http, Some("ftp://x.example")).is_err());
}

fn write_cert(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf, String) {
    let cert =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".into()])
            .unwrap();
    let (c, k) = (dir.join("cert.pem"), dir.join("key.pem"));
    let pem = cert.cert.pem();
    std::fs::write(&c, &pem).unwrap();
    std::fs::write(&k, cert.key_pair.serialize_pem()).unwrap();
    (c, k, pem)
}

#[tokio::test]
async fn bad_pem_error_names_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let (c, _k, _) = write_cert(dir.path());
    let bad = dir.path().join("bad.pem");
    std::fs::write(&bad, "not pem").unwrap();
    let err = load_tls(&c, &bad).await.unwrap_err();
    assert!(err.contains("bad.pem"), "{err}");
    let err = load_tls(&c, &dir.path().join("missing.pem"))
        .await
        .unwrap_err();
    assert!(err.contains("missing.pem"), "{err}");
}

#[tokio::test]
async fn tls_server_answers_health_only_to_a_client_that_trusts_the_cert() {
    let dir = tempfile::tempdir().unwrap();
    let (c, k, pem) = write_cert(dir.path());
    let cfg = load_tls(&c, &k).await.unwrap();
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let state = crate::test_support::state_with(data.path(), extra.path());
    let app = crate::build_router(state);
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = std_listener.local_addr().unwrap().port();
    std_listener.set_nonblocking(true).unwrap();
    tokio::spawn(async move {
        axum_server::from_tcp_rustls(std_listener, cfg)
            .serve(app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap()
    });
    let url = format!("https://localhost:{port}/v1/health");
    let trusting = reqwest::Client::builder()
        .add_root_certificate(reqwest::Certificate::from_pem(pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    assert_eq!(trusting.get(&url).send().await.unwrap().status(), 200);
    assert!(reqwest::Client::new().get(&url).send().await.is_err());
}
