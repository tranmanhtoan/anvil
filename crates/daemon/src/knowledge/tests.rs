use std::collections::HashSet;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use anvil_context::provenance::{LineEvidence, ProvenanceSource};
use anvil_protocol::{
    AuditReport, IndexAccepted, IndexParams, RunState, SearchHit, SendTurnRequest,
};
use reqwest::StatusCode;

use crate::test_support::{Fixture, serve};

fn para(tag: &str) -> String {
    format!("{tag}: this paragraph is long enough to pass the minimum chunk length rule easily.\n")
}

async fn wait_done(client: &reqwest::Client, base: &str, pid: &str, run: &str) -> AuditReport {
    for _ in 0..200 {
        let r = client
            .get(format!(
                "{base}/v1/projects/{pid}/knowledge/audit?run_id={run}"
            ))
            .send()
            .await
            .unwrap();
        if r.status() == StatusCode::OK {
            let rep: AuditReport = r.json().await.unwrap();
            if rep.state != RunState::Running {
                return rep;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("index run did not finish");
}

async fn index(
    client: &reqwest::Client,
    base: &str,
    pid: &str,
    body: serde_json::Value,
) -> reqwest::Response {
    client
        .post(format!("{base}/v1/projects/{pid}/knowledge/index"))
        .json(&body)
        .send()
        .await
        .unwrap()
}

fn git_snapshot(repo: &std::path::Path) -> Vec<String> {
    ["status --porcelain", "rev-parse HEAD", "for-each-ref"]
        .iter()
        .map(|a| {
            let out = Command::new("git")
                .args(a.split(' '))
                .current_dir(repo)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        })
        .collect()
}

#[tokio::test]
async fn index_runs_to_done_and_leaves_git_untouched() {
    let fx = Fixture::new(&[]);
    std::fs::write(fx.repo.path().join("notes.md"), para("alpha")).unwrap();
    std::fs::write(fx.repo.path().join(".env"), "KEY=top-secret-value-1\n").unwrap();
    let project = fx
        .state
        .store
        .create_project("p", fx.repo.path().to_string_lossy(), "main")
        .unwrap();
    let (base, client, _) = serve(&fx.state).await;
    let before = git_snapshot(fx.repo.path());
    let index_before = std::fs::read(fx.repo.path().join(".git/index")).unwrap();

    let r = index(&client, &base, &project.id, serde_json::json!({})).await;
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let acc: IndexAccepted = r.json().await.unwrap();
    let rep = wait_done(&client, &base, &project.id, &acc.run_id).await;
    assert_eq!(rep.state, RunState::Done, "{:?}", rep.error);
    assert_eq!(rep.counts.secret_removed, 1);
    assert_eq!(rep.counts.kept, 1);
    assert!(rep.git_available);

    // AC 13: HEAD, refs, the working tree status and the index file are unchanged.
    assert_eq!(
        std::fs::read(fx.repo.path().join(".git/index")).unwrap(),
        index_before
    );
    assert_eq!(git_snapshot(fx.repo.path()), before);

    // Search finds the human chunk; `.env` text is nowhere.
    let hits: Vec<SearchHit> = client
        .get(format!(
            "{base}/v1/projects/{}/knowledge/search?q=paragraph",
            project.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    let runs: Vec<AuditReport> = client
        .get(format!("{base}/v1/projects/{}/knowledge/runs", project.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    let all = serde_json::to_string(&(&rep, &hits, &runs)).unwrap();
    assert!(!all.contains("top-secret"));
    // include_ai against a run that excluded AI chunks needs a re-index: 409.
    let r = client
        .get(format!(
            "{base}/v1/projects/{}/knowledge/search?q=paragraph&include_ai=true",
            project.id
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn validation_and_not_found() {
    let fx = Fixture::new(&[]);
    let project = fx
        .state
        .store
        .create_project("p", fx.repo.path().to_string_lossy(), "main")
        .unwrap();
    let (base, client, _) = serve(&fx.state).await;
    assert_eq!(
        index(&client, &base, "nope", serde_json::json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    for body in [
        serde_json::json!({"min_chunk_chars": 19}),
        serde_json::json!({"min_chunk_chars": 2001}),
        serde_json::json!({"max_chunk_chars": 199}),
        serde_json::json!({"max_chunk_chars": 8001}),
        serde_json::json!({"min_chunk_chars": 500, "max_chunk_chars": 400}),
        serde_json::json!({"bogus": 1}),
    ] {
        let r = index(&client, &base, &project.id, body.clone()).await;
        assert_eq!(
            r.status(),
            if body.get("bogus").is_some() {
                StatusCode::ACCEPTED
            } else {
                StatusCode::BAD_REQUEST
            },
            "{body}"
        );
        if r.status() == StatusCode::ACCEPTED {
            let acc: IndexAccepted = r.json().await.unwrap();
            wait_done(&client, &base, &project.id, &acc.run_id).await;
        }
    }
    let get = |p: String| {
        let c = client.clone();
        async move { c.get(p).send().await.unwrap().status() }
    };
    let s = format!("{base}/v1/projects/{}/knowledge/search", project.id);
    assert_eq!(get(s.clone()).await, StatusCode::BAD_REQUEST);
    assert_eq!(get(format!("{s}?q=")).await, StatusCode::BAD_REQUEST);
    assert_eq!(
        get(format!("{s}?q={}", "a".repeat(201))).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(format!("{s}?q=a&limit=0")).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(format!("{s}?q=a&limit=51")).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(get(format!("{s}?q=%22%2A")).await, StatusCode::BAD_REQUEST);
    assert_eq!(
        get(format!("{base}/v1/projects/nope/knowledge/search?q=a")).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(format!("{base}/v1/projects/nope/knowledge/audit")).await,
        StatusCode::NOT_FOUND
    );
    // A fresh project has no report yet.
    let fresh = fx
        .state
        .store
        .create_project("q", "/tmp/anvil-none", "main")
        .unwrap();
    assert_eq!(
        get(format!("{base}/v1/projects/{}/knowledge/audit", fresh.id)).await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_second_index_while_running_is_a_conflict() {
    let fx = Fixture::new(&[]);
    let project = fx
        .state
        .store
        .create_project("p", fx.repo.path().to_string_lossy(), "main")
        .unwrap();
    fx.state
        .store
        .begin_knowledge_run(&project.id, &IndexParams::default())
        .unwrap();
    let (base, client, _) = serve(&fx.state).await;
    assert_eq!(
        index(&client, &base, &project.id, serde_json::json!({}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
}

struct Panicking;
impl ProvenanceSource for Panicking {
    fn git_available(&self) -> bool {
        false
    }
    fn head_commit(&self) -> Option<String> {
        None
    }
    fn git_lines(&self, _: &str, _: usize) -> Vec<Option<LineEvidence>> {
        panic!("injected provenance failure")
    }
    fn ledger_hashes(&self, _: &str) -> HashSet<i64> {
        HashSet::new()
    }
}

#[tokio::test]
async fn a_panic_in_the_blocking_task_is_recorded_as_failed() {
    let fx = Fixture::new(&[]);
    let project = fx
        .state
        .store
        .create_project("p", fx.repo.path().to_string_lossy(), "main")
        .unwrap();
    *fx.state.source_override.lock().unwrap() = Some(Arc::new(Panicking));
    let (base, client, _) = serve(&fx.state).await;
    let acc: IndexAccepted = index(&client, &base, &project.id, serde_json::json!({}))
        .await
        .json()
        .await
        .unwrap();
    let rep = wait_done(&client, &base, &project.id, &acc.run_id).await;
    assert_eq!(rep.state, RunState::Failed);
    assert!(rep.error.unwrap().contains("crashed"));
    // The failed run no longer blocks a new one.
    *fx.state.source_override.lock().unwrap() = None;
    let r = index(&client, &base, &project.id, serde_json::json!({})).await;
    assert_eq!(r.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn applied_session_lines_become_ledger_evidence() {
    let fx = Fixture::new(&[]);
    let session = fx.session("mock");
    let (base, client, _) = serve(&fx.state).await;
    let content = "let first_value = compute_first(items);\nlet second_value = compute_second(items);\nlet third_value = compute_third(items);\nlet fourth_value = compute_fourth(items);\n}\nend";
    let turn = client
        .post(format!("{base}/v1/sessions/{}/turn", session.id))
        .json(&SendTurnRequest {
            prompt: format!("write:feature.rs:{content}"),
            has_image: None,
            new_wave: None,
            cascade: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(turn.status(), StatusCode::OK);
    let applied = client
        .post(format!("{base}/v1/sessions/{}/apply", session.id))
        .send()
        .await
        .unwrap();
    assert_eq!(applied.status(), StatusCode::OK);
    // Only the four qualifying lines are recorded; `}` and `end` are not.
    assert_eq!(
        fx.state
            .store
            .ledger_row_count(&session.project_id)
            .unwrap(),
        4
    );

    let acc: IndexAccepted = index(&client, &base, &session.project_id, serde_json::json!({}))
        .await
        .json()
        .await
        .unwrap();
    let rep = wait_done(&client, &base, &session.project_id, &acc.run_id).await;
    assert_eq!(
        (rep.counts.ai_authored_total, rep.counts.basis.ledger),
        (1, 1),
        "{rep:?}"
    );
    assert_eq!(rep.counts.ai_authored_excluded, 1);

    // A human edit in its own paragraph stays human; the AI lines stay AI.
    let path = fx.repo.path().join("feature.rs");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&format!("\n\n{}", para("human edit")));
    std::fs::write(&path, text).unwrap();
    let acc: IndexAccepted = index(
        &client,
        &base,
        &session.project_id,
        serde_json::json!({"max_chunk_chars": 200}),
    )
    .await
    .json()
    .await
    .unwrap();
    let rep = wait_done(&client, &base, &session.project_id, &acc.run_id).await;
    assert_eq!(rep.counts.ai_authored_total, 1, "{rep:?}");
    assert_eq!((rep.counts.kept, rep.counts.human_total), (1, 2), "{rep:?}");
}

#[tokio::test]
async fn a_ledger_write_failure_never_fails_the_apply_helper() {
    let fx = Fixture::new(&[]);
    let mut session = fx.session("mock");
    session.project_id = "missing-project".into();
    let patch = b"diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -0,0 +1 @@\n+let long_enough_line = compute();\n";
    // The foreign key rejects the row; the helper logs and returns.
    crate::ux::record_ledger(&fx.state, &session, patch);
    assert_eq!(
        fx.state.store.ledger_row_count("missing-project").unwrap(),
        0
    );
}
