//! Two-phase preflight scan against fake binaries, a fake home and a fake local LLM server.
use anvil_adapters::probe::{ScanEnv, scan_phase1, scan_phase2};
use anvil_protocol::{AdapterManifest, EngineStatus, PreflightReport};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn manifest(id: &str, command: &str, healthcheck: &[&str]) -> AdapterManifest {
    let hc = healthcheck
        .iter()
        .map(|a| format!("'{a}'"))
        .collect::<Vec<_>>()
        .join(", ");
    AdapterManifest::from_toml_str(&format!(
        "schema_version = 1\nid = \"{id}\"\ndisplay_name = \"{id}\"\ntransport = \"ndjson_stdio\"\n\
         [binary]\ncommand = '{command}'\n[healthcheck]\ncommand = [{hc}]\ntimeout_ms = 5000\n"
    ))
    .unwrap()
}

/// Serves one canned `/v1/models` response per connection.
async fn fake_llm() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let body = r#"{"object":"list","data":[{"id":"qwen3-coder"}]}"#;
            let _ = s
                .write_all(
                    format!("HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{body}")
                        .as_bytes(),
                )
                .await;
        }
    });
    port
}

async fn closed_port() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}

fn status(r: &PreflightReport, id: &str) -> EngineStatus {
    r.engines.iter().find(|e| e.id == id).unwrap().status
}

#[tokio::test]
async fn two_phase_scan_detects_verifies_and_probes() {
    let exe = env!("CARGO_BIN_EXE_anvil-fake-agent");
    let manifests =
        vec![
        // `acp` with stdin closed exits 0, so the healthcheck passes.
        manifest("codex", exe, &[exe, "acp"]),
        // Unknown mode exits 64.
        manifest("broken", exe, &[exe, "nope"]),
        manifest("claude-code", "definitely-not-installed-xyz", &["definitely-not-installed-xyz"]),
        AdapterManifest::from_toml_str(
            "schema_version = 1\nid = \"mock\"\ndisplay_name = \"Mock\"\ntransport = \"mock\"\n",
        )
        .unwrap(),
    ];
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".codex")).unwrap();
    std::fs::write(home.path().join(".codex/config.toml"), "").unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("CLAUDE.md"), "# rules").unwrap();
    let env = ScanEnv {
        path_var: Some(std::ffi::OsString::new()),
        pathext: None,
        home: Some(home.path().into()),
        root: Some(root.path().into()),
        llm_ports: vec![
            ("fake".into(), fake_llm().await),
            ("closed".into(), closed_port().await),
        ],
    };

    let r1 = scan_phase1(&manifests, &env).await;
    assert_eq!(r1.phase, 1);
    assert!(r1.elapsed_ms < 1_000, "phase 1 took {} ms", r1.elapsed_ms);
    assert_eq!(status(&r1, "codex"), EngineStatus::Detected);
    assert_eq!(status(&r1, "broken"), EngineStatus::Detected);
    assert_eq!(status(&r1, "claude-code"), EngineStatus::MissingBinary);
    assert_eq!(status(&r1, "mock"), EngineStatus::Builtin);
    let codex = r1.engines.iter().find(|e| e.id == "codex").unwrap();
    assert_eq!(codex.config_files.len(), 1);
    let claude = r1.engines.iter().find(|e| e.id == "claude-code").unwrap();
    assert!(
        claude.config_files[0].ends_with("CLAUDE.md"),
        "project rules found even without the binary"
    );
    let fake = &r1.local_llms[0];
    assert!(fake.reachable);
    assert_eq!(fake.models, vec!["qwen3-coder"]);
    assert!(!r1.local_llms[1].reachable);

    let r2 = scan_phase2(&manifests, r1).await;
    assert_eq!(r2.phase, 2);
    assert_eq!(status(&r2, "codex"), EngineStatus::Ready);
    assert_eq!(status(&r2, "broken"), EngineStatus::Unhealthy);
    assert_eq!(status(&r2, "claude-code"), EngineStatus::MissingBinary);
    assert_eq!(status(&r2, "mock"), EngineStatus::Builtin);
}
