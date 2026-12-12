//! Smoke test against a real local model server. Ignored by default; run with
//! `ANVIL_LIVE_LOCAL=1 cargo test -p anvil-local-harness --test live -- --ignored --nocapture`.
//! Uses ANVIL_LOCAL_BASE_URL / ANVIL_LOCAL_MODEL / ANVIL_LOCAL_WIRE (default: Ollama, first model).

use std::sync::Arc;

use anvil_adapters::{EngineAdapter, TurnInput};
use anvil_broker::{Broker, HookBus, TurnRateLimiter};
use anvil_local_harness::{LocalAdapter, LocalConfig};
use anvil_protocol::AutonomyTier;
use anvil_store::Store;
use tokio::sync::broadcast;

#[tokio::test]
#[ignore = "needs a running local model server"]
async fn fixes_a_typo_with_a_real_model() {
    if std::env::var("ANVIL_LIVE_LOCAL").is_err() {
        eprintln!("set ANVIL_LIVE_LOCAL=1 to run");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("hello.py"), "print(\"helo world\")\n").unwrap();
    let store = Store::open_in_memory().unwrap();
    let project = store.create_project("p", "/tmp/p", "main").unwrap();
    let session = store
        .create_session(
            &project.id,
            None,
            "local",
            "wt",
            &work.path().to_string_lossy(),
            AutonomyTier::High,
            None,
        )
        .unwrap();
    let (tx, _) = broadcast::channel(16);
    let broker = Arc::new(Broker::new(
        store,
        tx,
        HookBus::default(),
        TurnRateLimiter::per_minute(1000),
    ));
    let adapter = LocalAdapter::new(broker, LocalConfig::from_env());
    let out = adapter
        .run_turn(TurnInput {
            session_id: session.id,
            worktree_path: work.path().to_path_buf(),
            prompt: "hello.py has a typo: it should print \"hello world\". Fix it, then finish."
                .into(),
            autonomy_tier: AutonomyTier::High,
            mcp_url: None,
            mcp_servers: Vec::new(),
        })
        .await
        .expect("turn failed");
    for e in &out.events {
        eprintln!("{:?} {}", e.kind, e.payload);
    }
    eprintln!(
        "hello.py now: {:?}",
        std::fs::read_to_string(work.path().join("hello.py")).unwrap()
    );
    assert!(!out.events.is_empty());
}

/// A task with several files and a test loop: read the failing test, fix the code, re-run.
#[tokio::test]
#[ignore = "needs a running local model server"]
async fn fixes_a_failing_unit_test_with_a_real_model() {
    if std::env::var("ANVIL_LIVE_LOCAL").is_err() {
        eprintln!("set ANVIL_LIVE_LOCAL=1 to run");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let w = work.path();
    std::fs::write(
        w.join("calc.py"),
        "def add(a, b):\n    return a - b\n\n\ndef mul(a, b):\n    return a * b\n",
    )
    .unwrap();
    std::fs::write(
        w.join("test_calc.py"),
        "import unittest\nfrom calc import add, mul\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\n    def test_mul(self):\n        self.assertEqual(mul(2, 3), 6)\n\n\nif __name__ == \"__main__\":\n    unittest.main()\n",
    )
    .unwrap();
    let store = Store::open_in_memory().unwrap();
    let project = store.create_project("p", "/tmp/p", "main").unwrap();
    let session = store
        .create_session(
            &project.id,
            None,
            "local",
            "wt",
            &w.to_string_lossy(),
            AutonomyTier::High,
            None,
        )
        .unwrap();
    let (tx, _) = broadcast::channel(16);
    let broker = Arc::new(Broker::new(
        store,
        tx,
        HookBus::default(),
        TurnRateLimiter::per_minute(1000),
    ));
    let adapter = LocalAdapter::new(broker, LocalConfig::from_env());
    let out = adapter
        .run_turn(TurnInput {
            session_id: session.id,
            worktree_path: w.to_path_buf(),
            prompt: "Run `python3 -m unittest -v` in the project root. Fix whatever makes a test fail in calc.py (do not edit the tests), run the tests again to confirm they pass, then finish.".into(),
            autonomy_tier: AutonomyTier::High,
            mcp_url: None,
            mcp_servers: Vec::new(),
        })
        .await
        .expect("turn failed");
    for e in &out.events {
        let line = e.payload.to_string();
        eprintln!("{:?} {}", e.kind, &line[..line.len().min(260)]);
    }
    let fixed = std::fs::read_to_string(w.join("calc.py")).unwrap();
    eprintln!("calc.py now:\n{fixed}");
    eprintln!("tokens: {:?}", out.usage);
    assert!(fixed.contains("a + b"), "add() was not fixed");
    assert!(
        fixed.contains("def mul") && fixed.contains("a * b"),
        "mul() was damaged:\n{fixed}"
    );
}
