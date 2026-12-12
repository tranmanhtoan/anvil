//! External-adapter tests against the scripted fake agent. No network, no API spend.
use std::path::Path;
use std::sync::Arc;

use anvil_adapters::{AcpAdapter, CodexAdapter, EngineAdapter, NdjsonAdapter, TurnInput};
use anvil_broker::{Broker, Hook, HookBus, Trigger, TurnRateLimiter};
use anvil_protocol::{AdapterManifest, ApprovalStatus, AutonomyTier, EventKind};
use anvil_store::Store;
use tokio::sync::broadcast;

fn manifest(id: &str, transport: &str, mode: &str) -> AdapterManifest {
    let exe = env!("CARGO_BIN_EXE_anvil-fake-agent");
    AdapterManifest::from_toml_str(&format!(
        "schema_version = 1\nid = \"{id}\"\ndisplay_name = \"fake\"\ntransport = \"{transport}\"\n\
         [binary]\ncommand = '{exe}'\nargs = [\"{mode}\"]\n"
    ))
    .unwrap()
}

struct Env {
    broker: Arc<Broker>,
    store: Store,
    session_id: String,
    dir: tempfile::TempDir,
}

fn env(hooks: Vec<Hook>) -> Env {
    let store = Store::open_in_memory().unwrap();
    let p = store.create_project("p", "/tmp/p", "main").unwrap();
    let s = store
        .create_session(
            &p.id,
            None,
            "fake",
            "wt",
            "/tmp/wt",
            AutonomyTier::Low,
            None,
        )
        .unwrap();
    let (tx, _) = broadcast::channel(16);
    let broker = Arc::new(Broker::new(
        store.clone(),
        tx,
        HookBus::new(hooks).unwrap(),
        TurnRateLimiter::per_minute(100),
    ));
    Env {
        broker,
        store,
        session_id: s.id,
        dir: tempfile::tempdir().unwrap(),
    }
}

fn turn(e: &Env, prompt: &str, tier: AutonomyTier) -> TurnInput {
    TurnInput {
        session_id: e.session_id.clone(),
        worktree_path: e.dir.path().to_path_buf(),
        prompt: prompt.into(),
        autonomy_tier: tier,
        mcp_url: None,
        mcp_servers: Vec::new(),
    }
}

fn text(out: &anvil_adapters::TurnOutput) -> String {
    out.events
        .iter()
        .filter(|e| e.kind == EventKind::TextDelta)
        .filter_map(|e| e.payload["text"].as_str())
        .collect()
}

fn acp(e: &Env) -> AcpAdapter {
    AcpAdapter::new(manifest("kiro", "acp_stdio", "acp"), e.broker.clone())
}

#[tokio::test]
async fn acp_handshake_and_chunk_coalescing() {
    let e = env(vec![]);
    let out = acp(&e)
        .run_turn(turn(&e, "hi", AutonomyTier::Medium))
        .await
        .unwrap();
    assert_eq!(text(&out), "echo: hi");
    assert_eq!(out.events.len(), 1, "adjacent chunks are merged");
}

#[tokio::test]
async fn acp_fs_write_is_mediated_by_policy_and_autonomy() {
    let e = env(vec![]);
    let out = acp(&e)
        .run_turn(turn(&e, "write:src/a.txt:hello", AutonomyTier::Medium))
        .await
        .unwrap();
    assert_eq!(text(&out), "write ok");
    assert_eq!(
        std::fs::read_to_string(e.dir.path().join("src/a.txt")).unwrap(),
        "hello"
    );

    let out = acp(&e)
        .run_turn(turn(&e, "write:../escape.txt:x", AutonomyTier::Medium))
        .await
        .unwrap();
    assert!(text(&out).starts_with("write failed"), "{}", text(&out));
    assert!(!e.dir.path().parent().unwrap().join("escape.txt").exists());

    let out = acp(&e)
        .run_turn(turn(&e, "write:ro.txt:x", AutonomyTier::ReadOnly))
        .await
        .unwrap();
    assert!(text(&out).contains("denied"), "{}", text(&out));
    assert!(!e.dir.path().join("ro.txt").exists());
}

#[tokio::test]
async fn acp_fs_write_goes_through_hook_bus_exit_2() {
    #[cfg(windows)]
    let cmd = "echo no-writes 1>&2 & exit 2";
    #[cfg(not(windows))]
    let cmd = "echo no-writes 1>&2; exit 2";
    let hook = Hook {
        name: "guard".into(),
        trigger: Trigger::PreToolUse,
        matcher: Some("fs/write_text_file".into()),
        command: cmd.into(),
        timeout_ms: Some(5000),
    };
    let e = env(vec![hook]);
    let out = acp(&e)
        .run_turn(turn(&e, "write:a.txt:x", AutonomyTier::High))
        .await
        .unwrap();
    assert!(text(&out).contains("guard"), "{}", text(&out));
    assert!(!e.dir.path().join("a.txt").exists());
}

#[tokio::test]
async fn acp_fs_write_at_low_autonomy_waits_for_human_approval() {
    let e = env(vec![]);
    let adapter = acp(&e);
    let input = turn(&e, "write:b.txt:ok", AutonomyTier::Low);
    let task = tokio::spawn(async move { adapter.run_turn(input).await.unwrap() });
    let id = loop {
        if let Some(a) = e
            .store
            .list_approvals(Some(ApprovalStatus::Pending))
            .unwrap()
            .first()
        {
            break a.id.clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert!(
        !e.dir.path().join("b.txt").exists(),
        "must not write before approval"
    );
    e.broker.resolve(&id, true, None).unwrap();
    assert_eq!(text(&task.await.unwrap()), "write ok");
    assert!(Path::new(&e.dir.path().join("b.txt")).exists());
}

#[tokio::test]
async fn acp_permission_requests_route_through_broker() {
    let e = env(vec![]);
    let out = acp(&e)
        .run_turn(turn(&e, "perm", AutonomyTier::Medium))
        .await
        .unwrap();
    assert_eq!(text(&out), "permission:yes");
    let out = acp(&e)
        .run_turn(turn(&e, "perm", AutonomyTier::ReadOnly))
        .await
        .unwrap();
    assert_eq!(text(&out), "permission:no");
}

#[tokio::test]
async fn ndjson_runner_translates_stream_and_cost() {
    let e = env(vec![]);
    let adapter = NdjsonAdapter::new(manifest("claude-code", "ndjson_stdio", "ndjson"));
    let out = adapter
        .run_turn(turn(&e, "go", AutonomyTier::Low))
        .await
        .unwrap();
    assert_eq!(out.cost_usd, 0.5);
    assert_eq!(text(&out), "hello from claude");
    assert!(out.events.iter().any(|x| x.kind == EventKind::ToolCall));
    assert!(out.events.iter().any(|x| x.kind == EventKind::ToolResult));
}

#[tokio::test]
async fn missing_binary_is_a_clean_error() {
    let e = env(vec![]);
    let m = AdapterManifest::from_toml_str(
        "schema_version = 1\nid = \"x\"\ndisplay_name = \"x\"\ntransport = \"ndjson_stdio\"\n[binary]\ncommand = \"definitely-not-installed-xyz\"\n",
    )
    .unwrap();
    let err = NdjsonAdapter::new(m)
        .run_turn(turn(&e, "go", AutonomyTier::Low))
        .await
        .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("os error") || err.to_string().contains("not"),
        "{err}"
    );
}

fn codex(e: &Env) -> CodexAdapter {
    CodexAdapter::new(manifest("codex", "native_rpc", "codex"), e.broker.clone())
}

#[tokio::test]
async fn codex_handshake_and_agent_message() {
    let e = env(vec![]);
    let out = codex(&e)
        .run_turn(turn(&e, "hi", AutonomyTier::Medium))
        .await
        .unwrap();
    assert_eq!(text(&out), "echo: hi sandbox=workspaceWrite");
    let out = codex(&e)
        .run_turn(turn(&e, "hi", AutonomyTier::ReadOnly))
        .await
        .unwrap();
    assert!(text(&out).ends_with("sandbox=readOnly"));
}

#[tokio::test]
async fn codex_command_approval_routes_through_broker() {
    let e = env(vec![]);
    let out = codex(&e)
        .run_turn(turn(&e, "cmd", AutonomyTier::Medium))
        .await
        .unwrap();
    assert!(text(&out).starts_with("cmd:accept"), "{}", text(&out));
    assert!(
        out.events
            .iter()
            .any(|x| x.kind == EventKind::ToolResult && x.payload["ok"] == true)
    );
    let out = codex(&e)
        .run_turn(turn(&e, "cmd", AutonomyTier::ReadOnly))
        .await
        .unwrap();
    assert!(text(&out).starts_with("cmd:decline"), "{}", text(&out));
}

#[tokio::test]
async fn codex_command_at_low_autonomy_waits_for_human_approval() {
    let e = env(vec![]);
    let adapter = codex(&e);
    let input = turn(&e, "cmd", AutonomyTier::Low);
    let task = tokio::spawn(async move { adapter.run_turn(input).await.unwrap() });
    let id = loop {
        if let Some(a) = e
            .store
            .list_approvals(Some(ApprovalStatus::Pending))
            .unwrap()
            .first()
        {
            break a.id.clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!(e.store.get_approval(&id).unwrap().subject, "cargo build");
    e.broker.resolve(&id, false, None).unwrap();
    assert!(text(&task.await.unwrap()).starts_with("cmd:decline"));
}

#[tokio::test]
async fn codex_file_change_outside_worktree_is_declined() {
    let e = env(vec![]);
    let out = codex(&e)
        .run_turn(turn(&e, "write:inside.txt", AutonomyTier::Medium))
        .await
        .unwrap();
    assert!(text(&out).starts_with("file:accept"), "{}", text(&out));
    assert!(e.dir.path().join("inside.txt").exists());
    let out = codex(&e)
        .run_turn(turn(&e, "write:../outside.txt", AutonomyTier::High))
        .await
        .unwrap();
    assert!(text(&out).starts_with("file:decline"), "{}", text(&out));
    assert!(!e.dir.path().parent().unwrap().join("outside.txt").exists());
}

#[tokio::test]
async fn codex_failed_turn_is_an_error() {
    let e = env(vec![]);
    let err = codex(&e)
        .run_turn(turn(&e, "fail", AutonomyTier::Medium))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("boom"), "{err}");
}

#[tokio::test]
async fn external_engines_get_the_sandbox_note_after_the_users_words() {
    let e = env(vec![]);
    let out = acp(&e)
        .run_turn(turn(&e, "note?", AutonomyTier::Medium))
        .await
        .unwrap();
    assert_eq!(text(&out), "note:yes", "ACP");
    let out = codex(&e)
        .run_turn(turn(&e, "note?", AutonomyTier::Medium))
        .await
        .unwrap();
    assert!(text(&out).contains("note:yes"), "Codex: {}", text(&out));
}
