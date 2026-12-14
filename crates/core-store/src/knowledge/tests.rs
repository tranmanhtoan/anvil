use std::time::Instant;

use anvil_protocol::{Basis, ChunkOutcome};

use super::*;

fn store_with_project() -> (Store, String) {
    let s = Store::open_in_memory().unwrap();
    let p = s.create_project("p", "/r", "main").unwrap();
    (s, p.id)
}

fn rec(path: &str, outcome: ChunkOutcome, prov: Provenance, text: &str) -> ChunkRecord {
    ChunkRecord {
        path: path.into(),
        start_line: 1,
        end_line: 2,
        content_hash: format!("h-{path}-{text}"),
        provenance: prov,
        basis: Basis::None,
        outcome,
        text: (outcome == ChunkOutcome::Kept).then(|| text.to_string()),
    }
}

fn summary(records: &[ChunkRecord]) -> RunSummary {
    let mut c = AuditCounts {
        chunks_total: records.len() as u64,
        ..Default::default()
    };
    for r in records {
        match r.outcome {
            ChunkOutcome::Kept => c.kept += 1,
            ChunkOutcome::AiExcluded => c.ai_authored_excluded += 1,
            _ => {}
        }
    }
    RunSummary {
        counts: c,
        files_scanned: 1,
        files_skipped: 0,
        git_available: true,
        head_commit: Some("abc".into()),
    }
}

fn index(s: &Store, pid: &str, include_ai: bool, records: &[ChunkRecord]) -> StoreResult<String> {
    let id = s.begin_knowledge_run(
        pid,
        &IndexParams {
            include_ai,
            ..Default::default()
        },
    )?;
    s.complete_knowledge_run(&id, records, &summary(records))?;
    Ok(id)
}

fn fts_ok(s: &Store) {
    s.with_conn(|c| {
        let check: String = c.query_row(
            "INSERT INTO knowledge_fts(knowledge_fts) VALUES ('integrity-check') RETURNING 'ok'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(check, "ok");
        Ok(())
    })
    .unwrap();
}

#[test]
fn fts5_is_available() {
    let s = Store::open_in_memory().unwrap();
    s.with_conn(|c| {
        c.execute_batch("CREATE VIRTUAL TABLE t USING fts5(x)")?;
        Ok(())
    })
    .expect("SQLite was built without FTS5");
}

#[test]
fn search_is_human_only_unless_the_run_included_ai() {
    let (s, pid) = store_with_project();
    let records = vec![
        rec(
            "h.rs",
            ChunkOutcome::Kept,
            Provenance::Human,
            "needle from a person",
        ),
        rec(
            "a.rs",
            ChunkOutcome::Kept,
            Provenance::Ai,
            "needle from a model",
        ),
        rec(
            "x.rs",
            ChunkOutcome::AiExcluded,
            Provenance::Ai,
            "needle excluded",
        ),
    ];
    // A run without include_ai only has text for human chunks (the indexer drops AI ones).
    index(&s, &pid, false, &records[..1]).unwrap();
    let hits = s.search_knowledge(&pid, "needle", 10, false).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].provenance, Provenance::Human);
    assert!(matches!(
        s.search_knowledge(&pid, "needle", 10, true),
        Err(StoreError::NeedsReindex)
    ));
    index(&s, &pid, true, &records).unwrap();
    assert_eq!(
        s.search_knowledge(&pid, "needle", 10, true).unwrap().len(),
        2
    );
    // The human-only layer holds even when an AI chunk with text exists in the run.
    let hits = s.search_knowledge(&pid, "needle", 10, false).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "h.rs");
}

#[test]
fn hostile_query_text_cannot_reach_fts_syntax() {
    let (s, pid) = store_with_project();
    index(
        &s,
        &pid,
        false,
        &[rec(
            "a.rs",
            ChunkOutcome::Kept,
            Provenance::Human,
            "alpha beta NEAR gamma",
        )],
    )
    .unwrap();
    for q in [
        "alpha*",
        "NEAR(alpha beta)",
        "-alpha",
        "alpha OR",
        "a\"b",
        "col:alpha",
    ] {
        assert!(s.search_knowledge(&pid, q, 10, false).is_ok(), "{q}");
    }
    assert_eq!(s.search_knowledge(&pid, "alp", 10, false).unwrap().len(), 1);
    assert_eq!(
        s.search_knowledge(&pid, "-alpha NEAR", 10, false)
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        s.search_knowledge(&pid, " *-\" ", 10, false),
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        s.search_knowledge(&pid, "", 10, false),
        Err(StoreError::Invalid(_))
    ));
}

#[test]
fn only_the_latest_done_run_is_searched_and_pruning_keeps_five() {
    let (s, pid) = store_with_project();
    let mut ids = Vec::new();
    for i in 0..7 {
        let r = [rec(
            &format!("f{i}.rs"),
            ChunkOutcome::Kept,
            Provenance::Human,
            &format!("word{i} common"),
        )];
        ids.push(index(&s, &pid, false, &r).unwrap());
        // Distinct start times so ordering is by run, not by tie-break.
        s.with_conn(|c| {
            c.execute(
                "UPDATE knowledge_runs SET started_at = ?1 WHERE id = ?2",
                params![100 + i as i64, ids[i]],
            )?;
            Ok(())
        })
        .unwrap();
    }
    let hits = s.search_knowledge(&pid, "common", 50, false).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "f6.rs");
    // Pruning ran on each completion: at most five runs, and old chunks and FTS rows are gone.
    assert!(s.list_runs(&pid).unwrap().len() <= 5);
    let total_runs: i64 = s
        .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM knowledge_runs", [], |r| r.get(0))?))
        .unwrap();
    assert!(total_runs <= 5);
    let orphans: i64 = s
        .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM knowledge_chunks WHERE run_id NOT IN (SELECT id FROM knowledge_runs)", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(orphans, 0);
    fts_ok(&s);
}

#[test]
fn cascades_and_failed_runs_leave_the_fts_index_consistent() {
    let (s, pid) = store_with_project();
    index(
        &s,
        &pid,
        false,
        &[rec(
            "a.rs",
            ChunkOutcome::Kept,
            Provenance::Human,
            "doomed words",
        )],
    )
    .unwrap();
    let id = s
        .begin_knowledge_run(&pid, &IndexParams::default())
        .unwrap();
    s.with_conn(|c| {
        let tx = c.transaction()?;
        insert_batch(
            &tx,
            &id,
            &[rec(
                "b.rs",
                ChunkOutcome::Kept,
                Provenance::Human,
                "failing words",
            )],
        )?;
        tx.commit()?;
        Ok(())
    })
    .unwrap();
    s.fail_knowledge_run(&id, "boom").unwrap();
    fts_ok(&s);
    let r = s.latest_report(&pid, Some(&id)).unwrap().unwrap();
    assert_eq!(
        (r.state, r.error.as_deref()),
        (RunState::Failed, Some("boom"))
    );
    assert_eq!(
        s.search_knowledge(&pid, "failing", 10, false)
            .unwrap()
            .len(),
        0
    );
    s.delete_project(&pid).unwrap();
    fts_ok(&s);
    let n: i64 = s
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM knowledge_fts WHERE knowledge_fts MATCH 'doomed'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn report_round_trip_and_single_flight() {
    let (s, pid) = store_with_project();
    let recs = [rec(
        "a.rs",
        ChunkOutcome::Kept,
        Provenance::Human,
        "text one",
    )];
    let id = s
        .begin_knowledge_run(&pid, &IndexParams::default())
        .unwrap();
    assert!(matches!(
        s.begin_knowledge_run(&pid, &IndexParams::default()),
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        s.begin_knowledge_run("nope", &IndexParams::default()),
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(
        s.latest_report(&pid, None).unwrap().unwrap().state,
        RunState::Running
    );
    s.complete_knowledge_run(&id, &recs, &summary(&recs))
        .unwrap();
    let r = s.latest_report(&pid, None).unwrap().unwrap();
    assert_eq!(r.state, RunState::Done);
    assert_eq!((r.counts.kept, r.counts.chunks_total), (1, 1));
    assert_eq!(r.head_commit.as_deref(), Some("abc"));
    assert!(s.latest_report(&pid, Some("missing")).unwrap().is_none());
}

#[test]
fn recovery_marks_stale_running_runs_failed() {
    let (s, pid) = store_with_project();
    let id = s
        .begin_knowledge_run(&pid, &IndexParams::default())
        .unwrap();
    assert_eq!(s.recover_running_knowledge_runs().unwrap(), 1);
    let r = s.latest_report(&pid, Some(&id)).unwrap().unwrap();
    assert_eq!(r.state, RunState::Failed);
    assert_eq!(r.error.as_deref(), Some("daemon restarted"));
    assert_eq!(s.recover_running_knowledge_runs().unwrap(), 0);
}

#[test]
fn ledger_cap_evicts_the_oldest_and_hashes_round_trip() {
    let (s, pid) = store_with_project();
    let big = u64::MAX - 5;
    let line = |n: i64| vec![("a.rs".to_string(), n)];
    s.record_ledger_capped(&pid, None, None, &line(1), 10, 3)
        .unwrap();
    s.record_ledger_capped(&pid, None, None, &line(2), 20, 3)
        .unwrap();
    s.record_ledger_capped(&pid, None, None, &line(big as i64), 30, 3)
        .unwrap();
    s.record_ledger_capped(&pid, None, None, &line(4), 40, 3)
        .unwrap();
    let got = s.ledger_for_project(&pid).unwrap();
    let set = &got["a.rs"];
    assert_eq!(set.len(), 3);
    assert!(!set.contains(&1));
    assert!(set.contains(&(big as i64)));
    assert_eq!(*set.iter().find(|h| **h as u64 == big).unwrap() as u64, big);
    assert_eq!(s.ledger_row_count(&pid).unwrap(), 3);
}

#[test]
fn engine_stats_stays_fast_during_a_large_insert() {
    let (s, pid) = store_with_project();
    let records: Vec<ChunkRecord> = (0..50_000)
        .map(|i| {
            rec(
                &format!("f{}.rs", i % 100),
                ChunkOutcome::Kept,
                Provenance::Human,
                &format!("chunk {i} filler text for the index"),
            )
        })
        .collect();
    let writer = {
        let s = s.clone();
        let pid = pid.clone();
        std::thread::spawn(move || {
            let id = s
                .begin_knowledge_run(&pid, &IndexParams::default())
                .unwrap();
            s.complete_knowledge_run(&id, &records, &summary(&records))
                .unwrap();
        })
    };
    let mut times = Vec::new();
    while !writer.is_finished() && times.len() < 20 {
        let t = Instant::now();
        s.engine_stats("mock", 0).unwrap();
        times.push(t.elapsed().as_millis());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    writer.join().unwrap();
    assert!(!times.is_empty());
    times.sort();
    assert!(
        times[times.len() / 2] < 50,
        "median {}ms: {times:?}",
        times[times.len() / 2]
    );
    assert_eq!(
        s.latest_report(&pid, None).unwrap().unwrap().counts.kept,
        50_000
    );
}
