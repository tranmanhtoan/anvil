//! `anvild` refuses unsafe listener settings before touching the data dir (AC 18, AC 29).
use std::process::Command;

fn anvild(args: &[&str]) -> (i32, String) {
    let data = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_anvild"))
        .args(args)
        .arg("--data-dir")
        .arg(data.path())
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn non_loopback_bind_without_tls_or_flag_exits_with_the_message() {
    let (code, err) = anvild(&["--bind", "0.0.0.0:0"]);
    assert_ne!(code, 0);
    assert!(
        err.contains(
            "refusing to bind 0.0.0.0:0 without TLS; pass --tls-cert/--tls-key or --allow-insecure-remote"
        ),
        "{err}"
    );
}

#[test]
fn only_one_of_cert_and_key_exits_2() {
    let (code, err) = anvild(&["--tls-cert", "cert.pem"]);
    assert_eq!(code, 2, "{err}");
    let (code, _) = anvild(&["--tls-key", "key.pem"]);
    assert_eq!(code, 2);
}

#[test]
fn malformed_public_url_exits_2() {
    let (code, err) = anvild(&["--public-url", "not a url"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--public-url"));
}

#[test]
fn unreadable_pem_exits_non_zero_naming_the_file() {
    let (code, err) = anvild(&[
        "--bind",
        "127.0.0.1:0",
        "--tls-cert",
        "/nonexistent/cert.pem",
        "--tls-key",
        "/nonexistent/key.pem",
    ]);
    assert_ne!(code, 0);
    assert!(err.contains("/nonexistent/cert.pem"), "{err}");
}
