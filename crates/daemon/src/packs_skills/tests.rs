use std::process::Command;
use std::sync::Arc;

use anvil_protocol::{RunWaveResponse, Session, SpecWaveState};
use reqwest::StatusCode;
use serde_json::json;

use crate::packs::tests::{Side, side};

use super::*;

/// A daemon with pack `demo` installed (skills `alpha` and `zeta`, both off).
async fn with_pack() -> Side {
    let a = side().await;
    let b = side().await;
    let key = a.keygen().await;
    a.write_skill("alpha");
    a.write_skill("zeta");
    let r = a
        .export(json!({"name":"demo","version":"1.0.0","include":["skills"]}))
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    let bytes = r.bytes().await.unwrap().to_vec();
    assert_eq!(
        b.import(bytes, Some(&key.fingerprint)).await.status(),
        StatusCode::CREATED
    );
    b
}

async fn set(b: &Side, skill: &str, enabled: bool) -> StatusCode {
    b.http
        .put(b.url(&format!("/v1/packs/demo/1.0.0/skills/{skill}")))
        .json(&json!({ "enabled": enabled }))
        .send()
        .await
        .unwrap()
        .status()
}

async fn new_session(b: &Side) -> Session {
    let r = b
        .http
        .post(b.url("/v1/sessions"))
        .json(&json!({"project_id": b.project, "engine_id": "mock"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    r.json().await.unwrap()
}

fn names(s: &[SkillSummary]) -> Vec<&str> {
    s.iter().map(|x| x.name.as_str()).collect()
}

#[tokio::test]
async fn toggles_404_on_unknowns_and_persist() {
    let b = with_pack().await;
    assert_eq!(set(&b, "alpha", true).await, StatusCode::NO_CONTENT);
    assert_eq!(set(&b, "nope", true).await, StatusCode::NOT_FOUND);
    let r = b
        .http
        .put(b.url("/v1/packs/other/1.0.0/skills/alpha"))
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(names(&live_skills(&b.fx.state)), ["alpha"]);
}

#[tokio::test]
async fn disabling_reaches_the_next_session_and_not_a_running_one() {
    let b = with_pack().await;
    let before = new_session(&b).await;
    assert!(session_skills(&b.fx.state, &before.id).is_empty());
    set(&b, "zeta", true).await;
    set(&b, "alpha", true).await;
    let running = new_session(&b).await;
    assert_eq!(
        names(&session_skills(&b.fx.state, &running.id)),
        ["alpha", "zeta"]
    );
    set(&b, "alpha", false).await;
    assert_eq!(
        names(&session_skills(&b.fx.state, &running.id)),
        ["alpha", "zeta"]
    );
    let next = new_session(&b).await;
    assert_eq!(names(&session_skills(&b.fx.state, &next.id)), ["zeta"]);
    assert!(session_skills(&b.fx.state, &before.id).is_empty());
}

#[tokio::test]
async fn the_live_set_does_not_depend_on_toggle_order() {
    let b = with_pack().await;
    set(&b, "alpha", true).await;
    set(&b, "zeta", true).await;
    let one = live_skills(&b.fx.state);
    set(&b, "zeta", false).await;
    set(&b, "alpha", false).await;
    set(&b, "zeta", true).await;
    set(&b, "alpha", true).await;
    assert_eq!(one, live_skills(&b.fx.state));
    assert_eq!(names(&one), ["alpha", "zeta"]);
}

#[tokio::test]
async fn forks_inherit_the_source_snapshot() {
    let b = with_pack().await;
    set(&b, "alpha", true).await;
    let src = new_session(&b).await;
    set(&b, "alpha", false).await;
    let child = Session {
        id: "child-x".into(),
        ..src.clone()
    };
    inherit_session_skills(&b.fx.state, &src.id, &child.id).unwrap();
    assert_eq!(names(&session_skills(&b.fx.state, "child-x")), ["alpha"]);
}

fn git(dir: &std::path::Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

/// Finding 5: a toggle between task 1 and task 2 of one wave leaves task 2's prefix unchanged.
#[tokio::test]
async fn tasks_of_one_wave_share_the_wave_snapshot() {
    let b = with_pack().await;
    set(&b, "alpha", true).await;
    b.write_repo(
        ".kiro/specs/chain/tasks.md",
        "# Chain\n- [ ] `1` write:a.txt:A\n- [ ] `2` write:b.txt:B depends_on: [1]\n",
    );
    git(b.fx.repo.path(), &["add", "."]);
    git(b.fx.repo.path(), &["commit", "-m", "spec"]);
    let hook: crate::WaveHook = Arc::new(|state: &AppState| {
        state
            .store
            .set_skill_enabled("demo", "1.0.0", "alpha", false)
            .unwrap();
        state
            .store
            .set_skill_enabled("demo", "1.0.0", "zeta", true)
            .unwrap();
    });
    *b.fx.state.wave_round_hook.lock().unwrap() = Some(hook);
    let req = json!({"project_id": b.project, "engine_id": "mock", "all": true});
    let r = b
        .http
        .post(b.url("/v1/specs/chain/run-wave"))
        .json(&req)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let done: RunWaveResponse = r.json().await.unwrap();
    assert_eq!(done.runs.len(), 2);
    assert!(done.runs.iter().all(|t| t.state == SpecWaveState::Done));
    let snap = |i: usize| {
        let id = done.runs[i].session_id.clone().unwrap();
        let skills = session_skills(&b.fx.state, &id);
        let prefix =
            anvil_local_harness::prompt::StablePrefix::new("m.rs:\n  fn m()\n", vec![], &skills);
        (skills, prefix.system)
    };
    let (first, first_prefix) = snap(0);
    let (second, second_prefix) = snap(1);
    assert_eq!(names(&first), ["alpha"]);
    assert_eq!(first, second);
    assert_eq!(first_prefix.as_bytes(), second_prefix.as_bytes());
    // The toggle did land: a session created after the wave sees the new set.
    assert_eq!(names(&live_skills(&b.fx.state)), ["zeta"]);
}
