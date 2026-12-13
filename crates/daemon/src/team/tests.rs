use anvil_protocol::{HealthStatus, Session};

use crate::test_support::{init_git_repo, make_session, state_with, write_mock_manifest};
use crate::turn::{Hop, execute_turn};
use crate::{ApiError, AppState};

struct Fixture {
    state: AppState,
    repo: tempfile::TempDir,
    _data: tempfile::TempDir,
    _extra: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let repo = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    init_git_repo(repo.path());
    write_mock_manifest(extra.path(), "mock-a", "vendor-a");
    write_mock_manifest(extra.path(), "mock-b", "vendor-b");
    let state = state_with(data.path(), extra.path());
    Fixture {
        state,
        repo,
        _data: data,
        _extra: extra,
    }
}

impl Fixture {
    fn session(&self, engine: &str) -> Session {
        make_session(&self.state, self.repo.path(), engine, None)
    }

    async fn turn(&self, session: &Session, prompt: &str) -> Result<(), ApiError> {
        let fresh = self.state.store.get_session(&session.id).unwrap();
        execute_turn(&self.state, fresh, prompt.into(), Hop::default())
            .await
            .map(|_| ())
            .map_err(|e| e.api)
    }

    fn health(&self, engine: &str) -> anvil_protocol::EngineHealth {
        self.state.store.get_health(engine).unwrap()
    }
}

#[tokio::test]
async fn three_failures_mark_the_engine_down() {
    let f = fixture();
    let s = f.session("mock-a");
    for expected in [
        HealthStatus::Healthy,
        HealthStatus::Degraded,
        HealthStatus::Down,
    ] {
        assert!(f.turn(&s, "fail:boom").await.is_err());
        assert_eq!(f.health("mock-a").status, expected);
    }
    assert_eq!(f.health("mock-a").consecutive_failures, 3);
    let stats = f.state.store.engine_stats("mock-a", 0).unwrap();
    assert_eq!((stats.done, stats.failed), (0, 3));
}

#[tokio::test]
async fn a_rate_limit_failure_marks_the_engine_down_at_once() {
    let f = fixture();
    let s = f.session("mock-a");
    assert!(f.turn(&s, "fail:HTTP 429 rate limit").await.is_err());
    let h = f.health("mock-a");
    assert_eq!(h.status, HealthStatus::Down);
    assert!(h.cooldown_until.is_some());
}

#[tokio::test]
async fn an_exhausted_quota_window_on_a_successful_turn_marks_the_engine_down_until_the_reset() {
    let f = fixture();
    let s = f.session("mock-a");
    f.turn(&s, "quota:100").await.unwrap();
    let h = f.health("mock-a");
    assert_eq!(h.status, HealthStatus::Down);
    assert_eq!(h.consecutive_failures, 0);
    let until = h.cooldown_until.unwrap();
    let now = crate::turn::unix_now();
    assert!(
        (until - now - 3600).abs() < 30,
        "cooldown {until} vs now {now}"
    );
    assert_eq!(f.state.store.engine_stats("mock-a", 0).unwrap().done, 1);
    // A window below 100 percent changes nothing.
    let other = f.session("mock-b");
    f.turn(&other, "quota:99").await.unwrap();
    assert_eq!(f.health("mock-b").status, HealthStatus::Healthy);
}

#[tokio::test]
async fn budget_refusals_and_user_errors_record_nothing() {
    let f = fixture();
    let limited = make_session(&f.state, f.repo.path(), "mock-a", Some(0.0));
    let err = f.turn(&limited, "write:a.txt:x").await.unwrap_err();
    assert!(matches!(err, ApiError::BudgetExceeded(_)));
    let s = f.session("mock-a");
    assert!(f.turn(&s, "write:../escape.txt:x").await.is_err());
    assert!(
        f.turn(&s, "fail:budget exceeded for this plan")
            .await
            .is_err()
    );
    let stats = f.state.store.engine_stats("mock-a", 0).unwrap();
    assert_eq!((stats.done, stats.failed), (0, 0));
    assert_eq!(f.health("mock-a"), anvil_protocol::EngineHealth::default());
}

#[tokio::test]
async fn the_image_flag_labels_the_task_multimodal() {
    let f = fixture();
    let s = f.session("mock-a");
    let fresh = f.state.store.get_session(&s.id).unwrap();
    let hop = Hop {
        has_image: true,
        ..Hop::default()
    };
    execute_turn(&f.state, fresh, "fix the crash".into(), hop)
        .await
        .unwrap();
    f.turn(&s, "fix the crash").await.unwrap();
    let rows = f.state.store.recent_stats("mock-a", 10).unwrap();
    assert_eq!(rows[0], ("debug".to_string(), "done".to_string()));
    assert_eq!(rows[1], ("multimodal".to_string(), "done".to_string()));
}

#[tokio::test]
async fn a_statistics_store_failure_does_not_change_the_turn_result() {
    let f = fixture();
    let s = f.session("mock-a");
    let db = f._data.path().join("anvil.db");
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute_batch("DROP TABLE engine_task_stats;").unwrap();
    f.turn(&s, "write:a.txt:x").await.unwrap();
    assert!(f.turn(&s, "fail:boom").await.is_err());
    assert_eq!(f.health("mock-a").consecutive_failures, 1);
}
