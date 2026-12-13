use std::process::Command;

use anvil_protocol::{
    AutonomyTier, EventKind, FailureClass, HealthStatus, SessionStatus, TeamRole, TeamSettingsPatch,
};

use super::{FailoverOutcome, try_failover};
use crate::installed::refresh_installed;
use crate::test_support::{Fixture, make_session_with_tier};
use crate::turn::{Hop, unix_now};

fn fixture() -> Fixture {
    Fixture::new(&[
        ("mock-a", "vendor-a"),
        ("mock-a2", "vendor-a"),
        ("mock-b", "vendor-b"),
        ("mock-c", "vendor-c"),
    ])
}

async fn roster(f: &Fixture, entries: &[(&str, TeamRole)]) {
    for (engine, role) in entries {
        f.state
            .store
            .put_roster(engine, *role, None, None, 1)
            .unwrap();
    }
    refresh_installed(&f.state).await;
}

fn depth(f: &Fixture, n: u8) {
    f.state
        .store
        .update_team_settings(&TeamSettingsPatch {
            max_depth: Some(n),
            ..Default::default()
        })
        .unwrap();
}

fn sessions(f: &Fixture) -> Vec<anvil_protocol::Session> {
    f.state.store.list_sessions(None).unwrap()
}

fn tree_of(f: &Fixture, session: &anvil_protocol::Session, sha: &str) -> String {
    let shadow = f
        .state
        .worktrees
        .open_shadow(&session.worktree_id, session.worktree_path.clone().into())
        .unwrap();
    let out = Command::new("git")
        .args(["--git-dir", shadow.shadow_dir().to_str().unwrap()])
        .args(["rev-parse", &format!("{sha}^{{tree}}")])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
async fn a_quota_failure_forks_to_a_different_vendor_and_reruns_the_prompt_once() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let a = f.session("mock-a");
    f.run(&a, "write:feature.rs:hello").await.unwrap();

    let resp = f.run(&a, "fail[mock-a]:insufficient_quota").await.unwrap();
    let info = resp.failover.expect("failover info");
    assert_eq!(
        (info.from_engine.as_str(), info.to_engine.as_str()),
        ("mock-a", "mock-b")
    );
    assert_eq!(info.reason, "quota");
    assert_eq!(info.from_session_id, a.id);
    assert_eq!(info.to_session_id, resp.session.id);

    let child = f.state.store.get_session(&info.to_session_id).unwrap();
    assert_eq!(child.engine_id, "mock-b");
    assert_eq!(child.parent_session_id.as_deref(), Some(a.id.as_str()));
    assert_eq!(child.status, SessionStatus::Idle);
    let parent = f.state.store.get_session(&a.id).unwrap();
    assert_eq!(parent.status, SessionStatus::Failed);

    // The child starts from the parent's last checkpoint, byte for byte.
    let handoff = f
        .state
        .store
        .list_events(&child.id, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == EventKind::Handoff)
        .unwrap();
    let parent_sha = f.state.store.latest_shadow_sha(&a.id).unwrap().unwrap();
    assert_eq!(
        tree_of(&f, &child, handoff.shadow_sha.as_deref().unwrap()),
        tree_of(&f, &parent, &parent_sha)
    );
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&child.worktree_path).join("feature.rs"))
            .unwrap(),
        "hello"
    );

    // The prompt ran once on the child: one preamble, then the original prompt.
    let starts: Vec<_> = f
        .state
        .store
        .list_events(&child.id, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EventKind::TurnStart)
        .collect();
    assert_eq!(starts.len(), 1);
    let prompt = starts[0].payload["prompt"].as_str().unwrap();
    assert!(prompt.starts_with("[handoff] engine mock-a hit quota."));
    assert!(prompt.ends_with("\n\nfail[mock-a]:insufficient_quota"));
    assert_eq!(prompt.matches("[handoff]").count(), 1);

    // Bookkeeping: failover row, a Failover event on the parent, the child's own stats.
    let rows = f.state.store.list_failovers(10).unwrap();
    assert_eq!((rows.len(), rows[0].to_engine.as_str()), (1, "mock-b"));
    assert!(
        f.state
            .store
            .list_events(&a.id, 0)
            .unwrap()
            .iter()
            .any(|e| e.kind == EventKind::Failover)
    );
    assert_eq!(f.state.store.engine_stats("mock-b", 0).unwrap().done, 1);
    assert_eq!(f.health("mock-a").status, HealthStatus::Down);
    assert_eq!(f.health("mock-b").status, HealthStatus::Healthy);
}

#[tokio::test]
async fn same_vendor_or_no_deputy_leaves_the_session_failed_with_an_attention_event() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-a2", TeamRole::Deputy)],
    )
    .await;
    let a = f.session("mock-a");
    let err = f
        .run(&a, "fail[mock-a]:insufficient_quota")
        .await
        .unwrap_err();
    assert!(err.failover_attempt.is_none());
    assert!(err.api.message().contains("insufficient_quota"));
    assert_eq!(sessions(&f).len(), 1);
    assert!(f.state.store.list_failovers(10).unwrap().is_empty());
    let parent = f.state.store.get_session(&a.id).unwrap();
    assert_eq!(parent.status, SessionStatus::Failed);
    let note = f
        .state
        .store
        .list_events(&a.id, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EventKind::Error)
        .find(|e| e.payload["needs_attention"] == true)
        .expect("needs_attention event");
    assert_eq!(note.payload["message"], "no eligible failover engine");
    assert_eq!(note.payload["reason"], "quota");
}

#[tokio::test]
async fn a_cold_installed_cache_means_no_failover() {
    let f = fixture();
    for (engine, role) in [("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)] {
        f.state
            .store
            .put_roster(engine, role, None, None, 1)
            .unwrap();
    }
    let a = f.session("mock-a");
    assert!(f.run(&a, "fail[mock-a]:insufficient_quota").await.is_err());
    assert_eq!(sessions(&f).len(), 1);
    refresh_installed(&f.state).await;
    let again = f.run(&a, "fail[mock-a]:insufficient_quota").await.unwrap();
    assert_eq!(again.failover.unwrap().to_engine, "mock-b");
}

#[tokio::test]
async fn the_default_depth_allows_one_hop_and_a_nested_failure_returns_the_original_error() {
    let f = fixture();
    roster(
        &f,
        &[
            ("mock-a", TeamRole::Lead),
            ("mock-b", TeamRole::Deputy),
            ("mock-c", TeamRole::Member),
        ],
    )
    .await;
    let a = f.session("mock-a");
    let err = f
        .run(&a, "fail[mock-a,mock-b]:insufficient_quota")
        .await
        .unwrap_err();
    let attempt = err.failover_attempt.expect("failover_attempt");
    assert_eq!(attempt.to_engine, "mock-b");
    assert!(attempt.error.contains("insufficient_quota"));
    assert!(err.api.message().contains("insufficient_quota"));
    let all = sessions(&f);
    assert_eq!(all.len(), 2, "no second hop at max_depth = 1");
    let child = all.iter().find(|s| s.engine_id == "mock-b").unwrap();
    assert_eq!(child.status, SessionStatus::Failed);
    assert_eq!(
        f.state.store.get_session(&a.id).unwrap().status,
        SessionStatus::Failed
    );
}

#[tokio::test]
async fn deeper_chains_never_return_to_a_tried_engine() {
    let f = fixture();
    roster(
        &f,
        &[
            ("mock-a", TeamRole::Lead),
            ("mock-b", TeamRole::Deputy),
            ("mock-c", TeamRole::Member),
        ],
    )
    .await;
    depth(&f, 3);
    let a = f.session("mock-a");
    let resp = f
        .run(&a, "fail[mock-a,mock-b]:insufficient_quota")
        .await
        .unwrap();
    let info = resp.failover.unwrap();
    assert_eq!(
        (info.from_engine.as_str(), info.to_engine.as_str()),
        ("mock-a", "mock-c")
    );
    assert_eq!(resp.session.engine_id, "mock-c");
    assert_eq!(sessions(&f).len(), 3);
    let hops: Vec<_> = f
        .state
        .store
        .list_failovers(10)
        .unwrap()
        .into_iter()
        .map(|r| (r.from_engine, r.to_engine))
        .collect();
    assert_eq!(hops.len(), 2);
    assert!(hops.contains(&("mock-a".into(), "mock-b".into())));
    assert!(hops.contains(&("mock-b".into(), "mock-c".into())));

    // With only a and b on the roster, the chain ends after b: nothing else is eligible.
    let g = fixture();
    roster(
        &g,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    depth(&g, 3);
    let a = g.session("mock-a");
    let err = g
        .run(&a, "fail[mock-a,mock-b]:insufficient_quota")
        .await
        .unwrap_err();
    assert_eq!(err.failover_attempt.unwrap().to_engine, "mock-b");
    assert_eq!(sessions(&g).len(), 2);
}

#[tokio::test]
async fn user_errors_never_fail_over_even_on_a_down_engine() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let now = unix_now();
    f.state
        .store
        .update_health("mock-a", now, |_| anvil_protocol::EngineHealth {
            status: HealthStatus::Down,
            cooldown_until: Some(now + 600),
            ..Default::default()
        })
        .unwrap();
    let a = f.session("mock-a");
    assert!(f.run(&a, "fail:budget exceeded").await.is_err());
    let limited = crate::test_support::make_session(&f.state, f.repo.path(), "mock-a", Some(0.0));
    assert!(f.run(&limited, "write:a.txt:x").await.is_err());
    assert_eq!(sessions(&f).len(), 2);
    assert!(f.state.store.list_failovers(10).unwrap().is_empty());
}

#[tokio::test]
async fn auth_failures_fail_over_and_mode_off_disables_it() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let a = f.session("mock-a");
    let resp = f.run(&a, "fail[mock-a]:not logged in").await.unwrap();
    assert_eq!(resp.failover.unwrap().reason, "auth_required");

    let g = fixture();
    roster(
        &g,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    g.state
        .store
        .update_team_settings(&TeamSettingsPatch {
            failover_mode: Some(anvil_protocol::FailoverMode::Off),
            ..Default::default()
        })
        .unwrap();
    let a = g.session("mock-a");
    assert!(g.run(&a, "fail[mock-a]:insufficient_quota").await.is_err());
    assert_eq!(sessions(&g).len(), 1);
}

#[tokio::test]
async fn a_third_transient_failure_that_takes_the_engine_down_fails_over() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let a = f.session("mock-a");
    for _ in 0..2 {
        assert!(f.run(&a, "fail[mock-a]:boom").await.is_err());
    }
    assert_eq!(sessions(&f).len(), 1);
    let resp = f.run(&a, "fail[mock-a]:boom").await.unwrap();
    assert_eq!(resp.failover.unwrap().to_engine, "mock-b");
}

#[tokio::test]
async fn the_child_budget_is_the_remaining_budget_and_the_tier_is_inherited() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let a = make_session_with_tier(
        &f.state,
        f.repo.path(),
        "mock-a",
        Some(5.0),
        AutonomyTier::Medium,
    );
    f.state.store.add_session_spend(&a.id, 2.0).unwrap();
    let resp = f.run(&a, "fail[mock-a]:insufficient_quota").await.unwrap();
    assert_eq!(resp.session.budget_limit_usd, Some(3.0));
    assert_eq!(resp.session.autonomy_tier, AutonomyTier::Medium);
}

#[tokio::test]
async fn no_remaining_budget_means_no_failover() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let a = make_session_with_tier(
        &f.state,
        f.repo.path(),
        "mock-a",
        Some(1.0),
        AutonomyTier::Low,
    );
    f.state.store.add_session_spend(&a.id, 1.0).unwrap();
    let out = try_failover(
        &f.state,
        &a,
        "p",
        &Hop::default(),
        FailureClass::Quota,
        None,
    )
    .await;
    assert!(matches!(out, FailoverOutcome::Skipped));
    assert_eq!(sessions(&f).len(), 1);
}

#[tokio::test]
async fn a_fork_failure_returns_the_original_error_with_the_attempt_and_no_row() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let a = f.session("mock-a");
    // The turn still runs (its sandbox is separate), but a new sandbox cannot be made.
    std::fs::remove_dir_all(f.repo.path().join(".git")).unwrap();
    let err = f
        .run(&a, "fail[mock-a]:insufficient_quota")
        .await
        .unwrap_err();
    let attempt = err.failover_attempt.expect("attempt");
    assert_eq!(attempt.to_engine, "mock-b");
    assert!(!attempt.error.is_empty());
    assert!(err.api.message().contains("insufficient_quota"));
    assert!(f.state.store.list_failovers(10).unwrap().is_empty());
    assert_eq!(sessions(&f).len(), 1);
}

#[tokio::test]
async fn a_local_engine_fails_over_to_the_cloud_only_when_allowed() {
    let f = fixture();
    roster(
        &f,
        &[("local", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let local = f.session("local");
    let hop = Hop::default();
    let out = try_failover(&f.state, &local, "hello", &hop, FailureClass::Quota, None).await;
    assert!(matches!(out, FailoverOutcome::Skipped));
    assert_eq!(sessions(&f).len(), 1);
    f.state
        .store
        .update_team_settings(&TeamSettingsPatch {
            allow_local_to_cloud: Some(true),
            ..Default::default()
        })
        .unwrap();
    let out = try_failover(&f.state, &local, "hello", &hop, FailureClass::Quota, None).await;
    let FailoverOutcome::Done(resp) = out else {
        panic!("expected a failover");
    };
    assert_eq!(resp.failover.unwrap().to_engine, "mock-b");
}

#[tokio::test]
async fn the_http_error_body_carries_the_original_error_and_the_failover_attempt() {
    let f = fixture();
    roster(
        &f,
        &[("mock-a", TeamRole::Lead), ("mock-b", TeamRole::Deputy)],
    )
    .await;
    let a = f.session("mock-a");
    let (base, http, _) = crate::test_support::serve(&f.state).await;
    let b = f.session("mock-a");
    let ok: serde_json::Value = http
        .post(format!("{base}/v1/sessions/{}/turn", b.id))
        .json(&serde_json::json!({"prompt": "fail[mock-a]:insufficient_quota"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ok["failover"]["to_engine"], "mock-b");
    let res = http
        .post(format!("{base}/v1/sessions/{}/turn", a.id))
        .json(&serde_json::json!({"prompt": "fail[mock-a,mock-b]:insufficient_quota"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);
    let body: serde_json::Value = res.json().await.unwrap();
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("insufficient_quota")
    );
    assert_eq!(body["failover_attempt"]["to_engine"], "mock-b");
}
