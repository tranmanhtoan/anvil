use anvil_protocol::{
    EngineHealth, FailoverMode, HealthStatus, TaskType, TeamRole, TeamSettingsPatch,
};
use rusqlite::params;

use crate::{Store, StoreError};

const NOW: i64 = 10_000_000;

fn stat(s: &Store, engine: &str, latency: i64, at: i64, done: bool) {
    s.insert_stat(engine, None, TaskType::Code, done, latency, 0.5, at)
        .unwrap();
}

#[test]
fn only_one_lead_and_repeating_the_lead_is_fine() {
    let s = Store::open_in_memory().unwrap();
    s.put_roster("a", TeamRole::Lead, None, None, NOW).unwrap();
    let again = s
        .put_roster("a", TeamRole::Lead, Some(false), Some(7), NOW + 5)
        .unwrap();
    assert_eq!(
        (again.enabled, again.priority, again.created_at),
        (false, 7, NOW)
    );
    let err = s
        .put_roster("b", TeamRole::Lead, None, None, NOW)
        .unwrap_err();
    assert!(matches!(err, StoreError::Conflict(_)));
    s.put_roster("b", TeamRole::Deputy, None, None, NOW)
        .unwrap();
    // A partial update keeps the stored enabled/priority.
    let kept = s
        .put_roster("a", TeamRole::Member, None, None, NOW)
        .unwrap();
    assert_eq!(
        (kept.enabled, kept.priority, kept.role),
        (false, 7, TeamRole::Member)
    );
    assert_eq!(s.list_roster().unwrap().len(), 2);
    assert!(matches!(
        s.put_roster("c", TeamRole::Member, None, Some(1001), NOW),
        Err(StoreError::Invalid(_))
    ));
    s.remove_roster("a").unwrap();
    assert!(matches!(s.remove_roster("a"), Err(StoreError::NotFound(_))));
}

#[test]
fn stats_ignore_rows_before_the_window() {
    let s = Store::open_in_memory().unwrap();
    let week = 7 * 86_400;
    stat(&s, "e", 100, NOW - week - 1, true);
    stat(&s, "e", 300, NOW - 10, true);
    stat(&s, "e", 500, NOW - 5, false);
    stat(&s, "other", 900, NOW - 5, true);
    let st = s.engine_stats("e", NOW - week).unwrap();
    assert_eq!((st.done, st.failed), (1, 1));
    assert_eq!(st.mean_latency_ms, 400);
    assert!((st.cost_usd - 1.0).abs() < 1e-9);
}

#[test]
fn p95_uses_nearest_rank_and_an_empty_window_is_zero() {
    let s = Store::open_in_memory().unwrap();
    let empty = s.engine_stats("e", 0).unwrap();
    assert_eq!(
        (
            empty.done,
            empty.failed,
            empty.mean_latency_ms,
            empty.p95_latency_ms
        ),
        (0, 0, 0, 0)
    );
    assert_eq!(empty.cost_usd, 0.0);
    stat(&s, "e", 100, NOW, true);
    assert_eq!(s.engine_stats("e", 0).unwrap().p95_latency_ms, 100);
    stat(&s, "e", 10, NOW, true);
    assert_eq!(s.engine_stats("e", 0).unwrap().p95_latency_ms, 100);
    let s2 = Store::open_in_memory().unwrap();
    for i in 1..=20 {
        stat(&s2, "e", i, NOW, true);
    }
    assert_eq!(s2.engine_stats("e", 0).unwrap().p95_latency_ms, 19);
    let two = Store::open_in_memory().unwrap();
    stat(&two, "e", 10, NOW, true);
    stat(&two, "e", 20, NOW, true);
    assert_eq!(two.engine_stats("e", 0).unwrap().p95_latency_ms, 20);
}

#[test]
fn prune_removes_old_stats_and_old_knowledge_runs_with_their_fts_rows() {
    let s = Store::open_in_memory().unwrap();
    stat(&s, "e", 1, NOW - 31 * 86_400, true);
    stat(&s, "e", 1, NOW - 29 * 86_400, true);
    s.with_conn(|c| {
        c.execute("INSERT INTO projects VALUES ('p','n','/r','main',1)", [])?;
        for i in 0..7i64 {
            c.execute(
                "INSERT INTO knowledge_runs (id, project_id, state, started_at) VALUES (?1,'p','done',?2)",
                params![format!("k{i}"), i],
            )?;
            c.execute(
                "INSERT INTO knowledge_chunks (run_id,path,start_line,end_line,content_hash,provenance,basis,outcome,text)
                 VALUES (?1,'a.rs',1,2,'h','human','none','kept','needle text')",
                params![format!("k{i}")],
            )?;
            let id = c.last_insert_rowid();
            c.execute(
                "INSERT INTO knowledge_fts(rowid, text) SELECT id, text FROM knowledge_chunks WHERE id = ?1",
                params![id],
            )?;
        }
        Ok(())
    })
    .unwrap();
    s.prune_retention(NOW).unwrap();
    assert_eq!(s.engine_stats("e", 0).unwrap().done, 1);
    s.with_conn(|c| {
        let runs: i64 = c.query_row("SELECT COUNT(*) FROM knowledge_runs", [], |r| r.get(0))?;
        let chunks: i64 = c.query_row("SELECT COUNT(*) FROM knowledge_chunks", [], |r| r.get(0))?;
        let hits: i64 = c.query_row(
            "SELECT COUNT(*) FROM knowledge_fts WHERE knowledge_fts MATCH 'needle'",
            [],
            |r| r.get(0),
        )?;
        let oldest: String = c.query_row(
            "SELECT id FROM knowledge_runs ORDER BY started_at LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        assert_eq!((runs, chunks, hits), (5, 5, 5));
        assert_eq!(oldest, "k2");
        Ok(())
    })
    .unwrap();
}

#[test]
fn concurrent_health_updates_do_not_lose_increments() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("anvil.db");
    Store::open(&db).unwrap();
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let db = db.clone();
            std::thread::spawn(move || {
                let s = Store::open(&db).unwrap();
                s.update_health("e", NOW, |mut h| {
                    h.consecutive_failures += 1;
                    h
                })
                .unwrap();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let s = Store::open(&db).unwrap();
    assert_eq!(s.get_health("e").unwrap().consecutive_failures, 8);
}

#[test]
fn health_round_trips_and_defaults_to_healthy() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.get_health("x").unwrap(), EngineHealth::default());
    let h = s
        .update_health("x", NOW, |_| EngineHealth {
            status: HealthStatus::Down,
            consecutive_failures: 3,
            cooldown_until: Some(NOW + 60),
            down_count: 2,
            last_error_class: Some(anvil_protocol::FailureClass::Quota),
        })
        .unwrap();
    assert_eq!(s.get_health("x").unwrap(), h);
}

#[test]
fn deleting_a_session_removes_its_failover_rows() {
    let s = Store::open_in_memory().unwrap();
    s.with_conn(|c| {
        c.execute("INSERT INTO projects VALUES ('p','n','/r','main',1)", [])?;
        for id in ["s1", "s2"] {
            c.execute(
                "INSERT INTO sessions (id, project_id, engine_id, worktree_id, worktree_path, created_at)
                 VALUES (?1,'p','mock','w','/w',2)",
                params![id],
            )?;
        }
        Ok(())
    })
    .unwrap();
    s.insert_failover("s1", "s2", "a", "b", "quota", NOW)
        .unwrap();
    let list = s.list_failovers(10).unwrap();
    assert_eq!((list.len(), list[0].to_engine.as_str()), (1, "b"));
    s.with_conn(|c| {
        c.execute("DELETE FROM sessions WHERE id = 's2'", [])?;
        Ok(())
    })
    .unwrap();
    assert!(s.list_failovers(10).unwrap().is_empty());
}

#[test]
fn settings_merge_and_validate_at_the_boundaries() {
    let s = Store::open_in_memory().unwrap();
    let d = s.team_settings().unwrap();
    assert_eq!(
        (d.fail_threshold, d.max_depth, d.allow_local_to_cloud),
        (3, 1, false)
    );
    for (t, ok) in [(1, false), (2, true), (10, true), (11, false)] {
        let patch = TeamSettingsPatch {
            fail_threshold: Some(t),
            ..Default::default()
        };
        assert_eq!(s.update_team_settings(&patch).is_ok(), ok, "threshold {t}");
    }
    for (depth, ok) in [(0, false), (1, true), (3, true), (4, false)] {
        let patch = TeamSettingsPatch {
            max_depth: Some(depth),
            ..Default::default()
        };
        assert_eq!(s.update_team_settings(&patch).is_ok(), ok, "depth {depth}");
    }
    // A rejected patch leaves the stored values untouched.
    let before = s.team_settings().unwrap();
    let bad = TeamSettingsPatch {
        max_depth: Some(9),
        allow_local_to_cloud: Some(true),
        ..Default::default()
    };
    assert!(s.update_team_settings(&bad).is_err());
    assert_eq!(s.team_settings().unwrap(), before);
    // Only allow_local_to_cloud: max_depth keeps its value (spec-review finding 6).
    let merged = s
        .update_team_settings(&TeamSettingsPatch {
            max_depth: Some(3),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(merged.max_depth, 3);
    let merged = s
        .update_team_settings(&TeamSettingsPatch {
            allow_local_to_cloud: Some(true),
            ..Default::default()
        })
        .unwrap();
    assert!(merged.allow_local_to_cloud);
    assert_eq!(merged.max_depth, 3);
    let off = s
        .update_team_settings(&TeamSettingsPatch {
            failover_mode: Some(FailoverMode::Off),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(off.failover_mode, FailoverMode::Off);
    assert_eq!(s.team_settings().unwrap(), off);
}

#[test]
fn clear_stats_wipes_every_engine() {
    let s = Store::open_in_memory().unwrap();
    stat(&s, "a", 1, NOW, true);
    stat(&s, "b", 1, NOW, false);
    s.clear_stats().unwrap();
    assert_eq!(s.engine_stats("a", 0).unwrap().done, 0);
    assert_eq!(s.engine_stats("b", 0).unwrap().failed, 0);
}
#[test]
fn task_summary_groups_by_engine_and_type_inside_the_window() {
    let s = Store::open_in_memory().unwrap();
    let ins = |e: &str, t: TaskType, done: bool, lat: i64, cost: f64, at: i64| {
        s.insert_stat(e, None, t, done, lat, cost, at).unwrap()
    };
    ins("a", TaskType::Test, true, 100, 0.5, NOW);
    ins("a", TaskType::Test, true, 300, 0.0, NOW);
    ins("a", TaskType::Test, false, 200, 0.1, NOW);
    ins("a", TaskType::Code, true, 50, 0.0, NOW);
    ins("b", TaskType::Test, false, 10, 0.0, NOW);
    ins("a", TaskType::Test, true, 9_999, 9.0, NOW - 100); // before the cutoff
    let rows = s.engine_task_summary(NOW - 10).unwrap();
    assert_eq!(rows.len(), 3);
    let a_test = rows
        .iter()
        .find(|r| r.engine_id == "a" && r.task_type == "test")
        .unwrap();
    assert_eq!((a_test.done, a_test.failed), (2, 1));
    assert!((a_test.mean_latency_ms - 200.0).abs() < 1e-9);
    assert!((a_test.mean_cost_usd - 0.2).abs() < 1e-9);
    let b = rows.iter().find(|r| r.engine_id == "b").unwrap();
    assert_eq!((b.done, b.failed), (0, 1));
    assert!(s.engine_task_summary(NOW + 1).unwrap().is_empty());
}
