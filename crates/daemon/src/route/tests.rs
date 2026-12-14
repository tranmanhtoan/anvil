use anvil_protocol::{RouteSuggestResponse, Session, TaskType, TeamRole};
use serde_json::json;

use crate::installed::refresh_installed;
use crate::test_support::{init_git_repo, serve, state_with, write_mock_manifest};
use crate::turn::unix_now;

struct Rig {
    base: String,
    http: reqwest::Client,
    state: crate::AppState,
    project: String,
    _dirs: (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir),
}

async fn rig() -> Rig {
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_git_repo(repo.path());
    write_mock_manifest(extra.path(), "mock-a", "vendor-a");
    write_mock_manifest(extra.path(), "mock-b", "vendor-b");
    let state = state_with(data.path(), extra.path());
    refresh_installed(&state).await;
    let (base, http, _) = serve(&state).await;
    let project = state
        .store
        .create_project("p", repo.path().to_string_lossy().to_string(), "main")
        .unwrap()
        .id;
    Rig {
        base,
        http,
        state,
        project,
        _dirs: (data, extra, repo),
    }
}

impl Rig {
    fn roster(&self, engine: &str, role: TeamRole) {
        self.state
            .store
            .put_roster(engine, role, None, None, unix_now())
            .unwrap();
    }
    fn stats(&self, engine: &str, task: TaskType, done: u32, failed: u32) {
        for i in 0..done + failed {
            self.state
                .store
                .insert_stat(engine, None, task, i < done, 1000, 0.0, unix_now())
                .unwrap();
        }
    }
    async fn suggest(&self, body: serde_json::Value) -> reqwest::Response {
        self.http
            .post(format!("{}/v1/route/suggest", self.base))
            .json(&body)
            .send()
            .await
            .unwrap()
    }
    async fn create(&self, body: serde_json::Value) -> reqwest::Response {
        let mut b = json!({"project_id": self.project});
        b.as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        self.http
            .post(format!("{}/v1/sessions", self.base))
            .json(&b)
            .send()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn suggest_ranks_the_better_track_record_first_with_reasons() {
    let r = rig().await;
    r.roster("mock-a", TeamRole::Member);
    r.roster("mock-b", TeamRole::Member);
    r.stats("mock-a", TaskType::Test, 2, 8);
    r.stats("mock-b", TaskType::Test, 9, 1);
    let res = r
        .suggest(json!({"prompt": "write tests for the parser"}))
        .await;
    assert_eq!(res.status(), 200);
    let body: RouteSuggestResponse = res.json().await.unwrap();
    assert_eq!(body.task_type, TaskType::Test);
    let ids: Vec<_> = body.ranked.iter().map(|e| e.engine_id.as_str()).collect();
    assert_eq!(ids, ["mock-b", "mock-a"]);
    assert_eq!(body.ranked[0].reasons[0], "success 0.81 (9/10 test tasks)");
    assert_eq!(body.ranked[1].reasons[0], "success 0.31 (2/10 test tasks)");
}

#[tokio::test]
async fn suggest_validates_the_prompt_and_returns_an_empty_list_when_nothing_is_eligible() {
    let r = rig().await;
    assert_eq!(r.suggest(json!({"prompt": "  "})).await.status(), 400);
    let big = "x".repeat(20_001);
    assert_eq!(r.suggest(json!({"prompt": big})).await.status(), 400);
    let res = r.suggest(json!({"prompt": "fix the bug"})).await;
    assert_eq!(res.status(), 200);
    let body: RouteSuggestResponse = res.json().await.unwrap();
    assert_eq!(body.task_type, TaskType::Debug);
    assert!(body.ranked.is_empty());
}

#[tokio::test]
async fn auto_picks_the_top_engine_and_other_ids_are_untouched() {
    let r = rig().await;
    r.roster("mock-a", TeamRole::Member);
    r.roster("mock-b", TeamRole::Member);
    r.stats("mock-b", TaskType::Test, 9, 1);
    r.stats("mock-a", TaskType::Test, 2, 8);
    let s: Session = r
        .create(json!({"engine_id": "auto", "route_prompt": "add unit tests"}))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(s.engine_id, "mock-b");
    // Explicit ids are never altered, even when the router prefers another engine.
    let s: Session = r
        .create(json!({"engine_id": "mock-a", "route_prompt": "add unit tests"}))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(s.engine_id, "mock-a");
    assert_eq!(r.create(json!({"engine_id": "nope"})).await.status(), 400);
    let big = "x".repeat(20_001);
    let res = r
        .create(json!({"engine_id": "auto", "route_prompt": big}))
        .await;
    assert_eq!(res.status(), 400);
}

#[tokio::test]
async fn auto_without_a_prompt_ranks_for_other_and_an_image_needs_multimodal() {
    let r = rig().await;
    r.roster("mock-a", TeamRole::Lead);
    r.roster("mock-b", TeamRole::Multimodal);
    let s: Session = r
        .create(json!({"engine_id": "auto"}))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(s.engine_id, "mock-a");
    let s: Session = r
        .create(json!({"engine_id": "auto", "route_has_image": true}))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(s.engine_id, "mock-b");
}

#[tokio::test]
async fn auto_with_nothing_eligible_is_a_409() {
    let r = rig().await;
    assert_eq!(r.create(json!({"engine_id": "auto"})).await.status(), 409);
    r.roster("mock-a", TeamRole::Lead);
    // Only a non-multimodal engine is rostered, so an image task has nobody.
    let res = r
        .create(json!({"engine_id": "auto", "route_has_image": true}))
        .await;
    assert_eq!(res.status(), 409);
}

#[tokio::test]
async fn delete_stats_wipes_history_but_keeps_roster_and_health() {
    let r = rig().await;
    r.roster("mock-a", TeamRole::Lead);
    r.stats("mock-a", TaskType::Code, 3, 0);
    let res = r
        .http
        .delete(format!("{}/v1/team/stats", r.base))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 204);
    assert!(r.state.store.engine_task_summary(0).unwrap().is_empty());
    assert_eq!(r.state.store.list_roster().unwrap().len(), 1);
}
