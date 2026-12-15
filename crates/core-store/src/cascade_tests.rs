use anvil_protocol::{
    AutonomyTier, CascadeSettingsPatch, CascadeState, Escalation, GateConfig, GateOutcome,
    GateStep, StepKind, TaskType, Verdict,
};
use rusqlite::Connection;

use crate::{
    MIGRATIONS, NewGateRun, NewOracleCall, NewRun, RunPatch, SCHEMA_SQL, Store, StoreError,
};

fn count(s: &Store, sql: &str) -> i64 {
    s.with_conn(|c| Ok(c.query_row(sql, [], |r| r.get(0))?))
        .unwrap()
}

fn cfg() -> GateConfig {
    GateConfig {
        version: 1,
        fail_fast: true,
        steps: vec![GateStep {
            name: "t".into(),
            kind: StepKind::Test,
            argv: vec!["git".into(), "--version".into()],
            cwd: None,
            timeout_s: None,
        }],
    }
}

/// Store with project `p` and sessions `s1`, `s2`.
fn fixture() -> Store {
    let s = Store::open_in_memory().unwrap();
    let p = s.create_project("n", "/r", "main").unwrap();
    for _ in 0..2 {
        s.create_session(&p.id, None, "mock", "w", "/w", AutonomyTier::Low, None)
            .unwrap();
    }
    s
}

fn ids(s: &Store) -> (String, Vec<String>) {
    let p = s.list_projects().unwrap().remove(0);
    let sessions = s
        .list_sessions(Some(&p.id))
        .unwrap()
        .into_iter()
        .map(|x| x.id)
        .collect();
    (p.id, sessions)
}

fn new_run<'a>(id: &'a str, session: &'a str, project: &'a str) -> NewRun<'a> {
    NewRun {
        id,
        session_id: session,
        project_id: project,
        engine_id: "mock",
        task_type: "code",
        threshold: 2,
        base_sha: "abc",
        started_at: 10,
    }
}

#[test]
fn fresh_and_phase2_stores_reach_16_and_open_twice_is_a_noop() {
    assert_eq!(MIGRATIONS.len(), 16);
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("anvil.db");
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch(SCHEMA_SQL).unwrap();
        for (i, sql) in MIGRATIONS.iter().take(13).enumerate() {
            c.execute_batch(&format!(
                "BEGIN; {sql} PRAGMA user_version = {}; COMMIT;",
                i + 1
            ))
            .unwrap();
        }
        c.execute("INSERT INTO engine_task_stats (engine_id, task_type, outcome, latency_ms, finished_at) VALUES ('e','code','done',1,1)", []).unwrap();
    }
    for _ in 0..2 {
        let s = Store::open(&db).unwrap();
        assert_eq!(count(&s, "PRAGMA user_version"), 16);
        assert_eq!(
            count(
                &s,
                "SELECT COUNT(*) FROM engine_task_stats WHERE gate IS NULL"
            ),
            1
        );
        for t in [
            "cascade_runs",
            "cascade_gate_runs",
            "cascade_oracle_calls",
            "project_gates",
        ] {
            assert_eq!(count(&s, &format!("SELECT COUNT(*) FROM {t}")), 0);
        }
    }
    assert_eq!(
        count(&Store::open_in_memory().unwrap(), "PRAGMA user_version"),
        16
    );
}

#[test]
fn settings_default_merge_and_validation() {
    let s = Store::open_in_memory().unwrap();
    let d = s.cascade_settings().unwrap();
    assert_eq!(
        (
            d.enabled,
            d.threshold,
            d.oracle_timeout_s,
            d.max_packet_bytes
        ),
        (false, 2, 600, 32_768)
    );
    let patch = CascadeSettingsPatch {
        threshold: Some(3),
        oracle_engine: Some(Some("big".into())),
        escalation: Some(Escalation::Auto),
        ..Default::default()
    };
    let m = s.update_cascade_settings(&patch).unwrap();
    assert_eq!(
        (m.threshold, m.oracle_engine.as_deref(), m.escalation),
        (3, Some("big"), Escalation::Auto)
    );
    let kept = s
        .update_cascade_settings(&CascadeSettingsPatch {
            enabled: Some(true),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        (kept.threshold, kept.oracle_engine.as_deref(), kept.enabled),
        (3, Some("big"), true)
    );
    let cleared = s
        .update_cascade_settings(&CascadeSettingsPatch {
            oracle_engine: Some(None),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cleared.oracle_engine, None);
    let bad = |p: CascadeSettingsPatch| {
        matches!(s.update_cascade_settings(&p), Err(StoreError::Invalid(_)))
    };
    assert!(bad(CascadeSettingsPatch {
        threshold: Some(0),
        ..Default::default()
    }));
    assert!(bad(CascadeSettingsPatch {
        threshold: Some(6),
        ..Default::default()
    }));
    assert!(bad(CascadeSettingsPatch {
        max_packet_bytes: Some(4095),
        ..Default::default()
    }));
    assert!(bad(CascadeSettingsPatch {
        max_packet_bytes: Some(131_073),
        ..Default::default()
    }));
    assert!(bad(CascadeSettingsPatch {
        oracle_budget_usd: Some(0.0),
        ..Default::default()
    }));
    assert!(bad(CascadeSettingsPatch {
        oracle_budget_usd: Some(100.01),
        ..Default::default()
    }));
    assert!(bad(CascadeSettingsPatch {
        max_oracle_calls_per_turn: Some(6),
        ..Default::default()
    }));
    assert!(bad(CascadeSettingsPatch {
        oracle_timeout_s: Some(29),
        ..Default::default()
    }));
    assert!(bad(CascadeSettingsPatch {
        oracle_timeout_s: Some(3601),
        ..Default::default()
    }));
    assert_eq!(
        s.cascade_settings().unwrap().threshold,
        3,
        "a rejected patch stores nothing"
    );
}

#[test]
fn gate_put_get_baseline_delete_and_project_cascade() {
    let s = fixture();
    let (pid, _) = ids(&s);
    assert!(s.get_gate(&pid).unwrap().is_none());
    s.put_gate(&pid, &cfg(), "inline", None, 5).unwrap();
    s.set_gate_baseline(&pid, "failed", Some("t")).unwrap();
    let g = s.get_gate(&pid).unwrap().unwrap();
    assert_eq!(
        (
            g.baseline.as_deref(),
            g.baseline_failed_step.as_deref(),
            g.config.clone()
        ),
        (Some("failed"), Some("t"), cfg())
    );
    s.put_gate(&pid, &cfg(), "file", Some("sha"), 6).unwrap();
    let g = s.get_gate(&pid).unwrap().unwrap();
    assert_eq!(
        (g.baseline, g.file_sha256.as_deref(), g.source.as_str()),
        (None, Some("sha"), "file")
    );
    assert!(matches!(
        s.set_gate_baseline("nope", "passed", None),
        Err(StoreError::NotFound(_))
    ));
    assert!(s.delete_gate(&pid).unwrap() && !s.delete_gate(&pid).unwrap());
    s.put_gate(&pid, &cfg(), "inline", None, 5).unwrap();
    s.delete_project(&pid).unwrap();
    assert_eq!(count(&s, "SELECT COUNT(*) FROM project_gates"), 0);
}

#[test]
fn one_running_run_per_session_and_run_lifecycle() {
    let s = fixture();
    let (pid, sess) = ids(&s);
    s.insert_run(&new_run("r1", &sess[0], &pid)).unwrap();
    assert!(matches!(
        s.insert_run(&new_run("r2", &sess[0], &pid)),
        Err(StoreError::Conflict(_))
    ));
    s.insert_run(&new_run("r3", &sess[1], &pid)).unwrap();
    assert!(s.has_running_cascade(&sess[0]).unwrap());
    s.update_run(
        "r1",
        &RunPatch {
            gate_failures: Some(1),
            packet: Some(("{}", "sha", 2)),
            ..Default::default()
        },
    )
    .unwrap();
    s.update_run(
        "r1",
        &RunPatch {
            state: Some(CascadeState::Finished),
            verdict: Some(Verdict::Repaired),
            finished_at: Some(20),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!s.has_running_cascade(&sess[0]).unwrap());
    s.insert_run(&new_run("r2", &sess[0], &pid)).unwrap();
    let v = s.get_run("r1", true).unwrap();
    assert_eq!(
        (
            v.state,
            v.verdict,
            v.gate_failures,
            v.packet.as_deref(),
            v.packet_bytes
        ),
        (
            CascadeState::Finished,
            Some(Verdict::Repaired),
            1,
            Some("{}"),
            Some(2)
        )
    );
    assert!(s.get_run("r1", false).unwrap().packet.is_none());
    assert!(matches!(
        s.get_run("zz", false),
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(s.list_cascade_runs(Some(&sess[0]), 10).unwrap().len(), 2);
    assert_eq!(s.list_cascade_runs(None, 1).unwrap().len(), 1);
}

#[test]
fn session_delete_cascades_runs_but_not_the_audit() {
    let s = fixture();
    let (pid, sess) = ids(&s);
    s.insert_run(&new_run("r1", &sess[0], &pid)).unwrap();
    s.insert_gate_run(&NewGateRun {
        run_id: "r1",
        seq: 1,
        session_id: &sess[0],
        result: GateOutcome::Failed,
        failed_step: Some("t"),
        exit_code: Some(1),
        timed_out: false,
        duration_ms: 5,
        steps: &[],
        trace: None,
        stats_row_id: Some(7),
        gate_inputs_changed: true,
        started_at: 11,
    })
    .unwrap();
    let withheld = vec![".env".to_string()];
    let call = NewOracleCall {
        kind: "escalation",
        run_id: Some("r1"),
        session_id: &sess[0],
        child_session_id: Some(&sess[1]),
        withheld_files: &withheld,
        oracle_engine: "big",
        vendor: "v",
        locality: "cloud",
        consent: "manual_confirmed",
        packet_sha256: "h",
        packet_bytes: 9,
        created_at: 12,
    };
    s.insert_oracle_call(&call).unwrap();
    let g = &s.list_gate_runs("r1").unwrap()[0];
    assert!(g.gate_inputs_changed && g.stats_row_id == Some(7));
    assert!(s.is_oracle_child(&sess[1]).unwrap() && !s.is_oracle_child(&sess[0]).unwrap());
    s.with_conn(|c| Ok(c.execute("DELETE FROM sessions", [])?))
        .unwrap();
    assert_eq!(count(&s, "SELECT COUNT(*) FROM cascade_runs"), 0);
    assert_eq!(count(&s, "SELECT COUNT(*) FROM cascade_gate_runs"), 0);
    let audit = s.list_oracle_calls(None, 10).unwrap();
    assert_eq!(
        (audit.len(), audit[0].withheld_files.clone()),
        (1, vec![".env".to_string()])
    );
}

#[test]
fn sweep_and_supersede() {
    let s = fixture();
    let (pid, sess) = ids(&s);
    s.insert_run(&new_run("r1", &sess[0], &pid)).unwrap();
    s.insert_run(&new_run("r2", &sess[1], &pid)).unwrap();
    s.update_run(
        "r2",
        &RunPatch {
            state: Some(CascadeState::AwaitingEscalation),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(s.supersede_awaiting(&sess[1], 30).unwrap(), 1);
    assert_eq!(s.supersede_awaiting(&sess[1], 31).unwrap(), 0);
    assert_eq!(
        s.get_run("r2", false).unwrap().verdict,
        Some(Verdict::Superseded)
    );
    assert_eq!(s.abort_running_cascades(40).unwrap(), 1);
    let r = s.get_run("r1", false).unwrap();
    assert_eq!(
        (r.state, r.verdict, r.reason.as_deref(), r.finished_at),
        (
            CascadeState::Finished,
            Some(Verdict::Aborted),
            Some("daemon_restart"),
            Some(40)
        )
    );
}

#[test]
fn stats_ids_gate_marks_summary_and_counts() {
    let s = Store::open_in_memory().unwrap();
    let ins = |done: bool| {
        s.insert_stat("e", None, TaskType::Code, done, 1, 0.0, 100)
            .unwrap()
    };
    let (a, b, c) = (ins(true), ins(true), ins(false));
    assert!(a < b && b < c);
    s.set_task_gate(a, true).unwrap();
    s.set_task_gate(b, false).unwrap();
    assert_eq!(
        count(
            &s,
            &format!("SELECT COUNT(*) FROM engine_task_stats WHERE gate = 'failed' AND id = {b}")
        ),
        1
    );
    assert_eq!(
        count(
            &s,
            "SELECT COUNT(*) FROM engine_task_stats WHERE gate IS NOT NULL"
        ),
        2
    );
    assert!(matches!(
        s.set_task_gate(999, true),
        Err(StoreError::NotFound(_))
    ));
    let sum = &s.engine_task_summary(0).unwrap()[0];
    assert_eq!(
        (sum.done, sum.failed),
        (1, 2),
        "done + gate failed counts as failed"
    );
    let st = s.engine_stats("e", 0).unwrap();
    assert_eq!(
        (st.done, st.failed, st.gate_passed, st.gate_failed),
        (2, 1, 1, 1)
    );
}
