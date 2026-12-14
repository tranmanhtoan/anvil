//! Knowledge index runs, their chunks (with external-content FTS5 rows) and the AI line ledger.
use std::collections::{HashMap, HashSet};

use anvil_protocol::{
    AuditCounts, AuditReport, BasisCounts, ChunkRecord, IndexParams, Provenance, RunState,
    SearchHit,
};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use uuid::Uuid;

use crate::{Store, StoreError, StoreResult};

/// Chunks inserted per transaction. The store lock is released between batches.
pub const BATCH_SIZE: usize = 500;
/// Newest knowledge runs kept per project.
pub const KEEP_RUNS: i64 = 5;
/// Ledger rows kept per project; the oldest are evicted first.
pub const LEDGER_CAP: usize = 200_000;
const SNIPPET_CHARS: usize = 300;

/// The numbers a finished run writes onto its row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    pub counts: AuditCounts,
    pub files_scanned: u64,
    pub files_skipped: u64,
    pub git_available: bool,
    pub head_commit: Option<String>,
}

/// Turns user input into an FTS5 AND query of quoted prefix terms. Tokens are runs of
/// alphanumerics only, so no FTS5 syntax can pass through.
pub fn fts_query(q: &str) -> StoreResult<String> {
    let terms: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect();
    if terms.is_empty() {
        return Err(StoreError::Invalid(
            "the query has no searchable words".into(),
        ));
    }
    Ok(terms.join(" "))
}

fn insert_batch(tx: &Transaction<'_>, run_id: &str, batch: &[ChunkRecord]) -> StoreResult<()> {
    let mut chunk = tx.prepare_cached(
        "INSERT INTO knowledge_chunks (run_id, path, start_line, end_line, content_hash, provenance, basis, outcome, text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let mut fts = tx.prepare_cached("INSERT INTO knowledge_fts (rowid, text) VALUES (?1, ?2)")?;
    for r in batch {
        chunk.execute(params![
            run_id,
            r.path,
            r.start_line,
            r.end_line,
            r.content_hash,
            r.provenance.as_str(),
            r.basis.as_str(),
            r.outcome.as_str(),
            r.text,
        ])?;
        if let (anvil_protocol::ChunkOutcome::Kept, Some(text)) = (r.outcome, &r.text) {
            fts.execute(params![tx.last_insert_rowid(), text])?;
        }
    }
    Ok(())
}

fn finish_tx(tx: &Transaction<'_>, run_id: &str, s: &RunSummary, now: i64) -> StoreResult<()> {
    let c = &s.counts;
    let basis = serde_json::to_string(&c.basis)?;
    tx.execute(
        "UPDATE knowledge_runs SET state = 'done', error = NULL, finished_at = ?2, head_commit = ?3,
           git_available = ?4, files_scanned = ?5, files_skipped = ?6, chunks_total = ?7, kept = ?8,
           duplicates_removed = ?9, too_short_removed = ?10, data_file_removed = ?11, secret_removed = ?12,
           ai_authored_excluded = ?13, ai_authored_total = ?14, human_total = ?15, basis_json = ?16
         WHERE id = ?1",
        params![
            run_id,
            now,
            s.head_commit,
            s.git_available as i64,
            s.files_scanned as i64,
            s.files_skipped as i64,
            c.chunks_total as i64,
            c.kept as i64,
            c.duplicates_removed as i64,
            c.too_short_removed as i64,
            c.data_file_removed as i64,
            c.secret_removed as i64,
            c.ai_authored_excluded as i64,
            c.ai_authored_total as i64,
            c.human_total as i64,
            basis,
        ],
    )?;
    tx.execute(
        "DELETE FROM knowledge_runs WHERE project_id = (SELECT project_id FROM knowledge_runs WHERE id = ?1)
           AND id IN (
             SELECT id FROM (
               SELECT id, ROW_NUMBER() OVER (PARTITION BY project_id ORDER BY started_at DESC, rowid DESC) AS rn
               FROM knowledge_runs WHERE project_id = (SELECT project_id FROM knowledge_runs WHERE id = ?1)
             ) WHERE rn > ?2)",
        params![run_id, KEEP_RUNS],
    )?;
    Ok(())
}

const REPORT_COLS: &str = "id, state, error, started_at, finished_at, head_commit, git_available,
  files_scanned, files_skipped, chunks_total, kept, duplicates_removed, too_short_removed,
  data_file_removed, secret_removed, ai_authored_excluded, ai_authored_total, human_total,
  basis_json, params_json";

fn report_from_row(r: &rusqlite::Row<'_>) -> StoreResult<AuditReport> {
    let u = |i: usize| -> rusqlite::Result<u64> { Ok(r.get::<_, i64>(i)?.max(0) as u64) };
    let state: String = r.get(1)?;
    let basis: BasisCounts = serde_json::from_str(&r.get::<_, String>(18)?).unwrap_or_default();
    let params: IndexParams = serde_json::from_str(&r.get::<_, String>(19)?)?;
    Ok(AuditReport {
        run_id: r.get(0)?,
        state: RunState::parse(&state).ok_or(StoreError::InvalidEnum(state))?,
        error: r.get(2)?,
        started_at: r.get(3)?,
        finished_at: r.get(4)?,
        head_commit: r.get(5)?,
        git_available: r.get::<_, i64>(6)? != 0,
        files_scanned: u(7)?,
        files_skipped: u(8)?,
        counts: AuditCounts {
            chunks_total: u(9)?,
            kept: u(10)?,
            duplicates_removed: u(11)?,
            too_short_removed: u(12)?,
            data_file_removed: u(13)?,
            secret_removed: u(14)?,
            ai_authored_excluded: u(15)?,
            ai_authored_total: u(16)?,
            human_total: u(17)?,
            basis,
        },
        params,
    })
}

fn query_reports(
    c: &Connection,
    sql: &str,
    args: &[&dyn rusqlite::ToSql],
) -> StoreResult<Vec<AuditReport>> {
    let mut stmt = c.prepare(sql)?;
    let mut rows = stmt.query(args)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(report_from_row(row)?);
    }
    Ok(out)
}

impl Store {
    /// Inserts a `running` run. Fails with `Conflict` when the project already has one.
    pub fn begin_knowledge_run(&self, project_id: &str, p: &IndexParams) -> StoreResult<String> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            let running: i64 = tx.query_row(
                "SELECT COUNT(*) FROM knowledge_runs WHERE project_id = ?1 AND state = 'running'",
                params![project_id],
                |r| r.get(0),
            )?;
            if running > 0 {
                return Err(StoreError::Conflict(
                    "an index run is already in progress for this project".into(),
                ));
            }
            let exists: i64 = tx.query_row(
                "SELECT COUNT(*) FROM projects WHERE id = ?1",
                params![project_id],
                |r| r.get(0),
            )?;
            if exists == 0 {
                return Err(StoreError::NotFound(format!("project {project_id}")));
            }
            let id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO knowledge_runs (id, project_id, state, started_at, include_ai, params_json)
                 VALUES (?1, ?2, 'running', ?3, ?4, ?5)",
                params![
                    id,
                    project_id,
                    Utc::now().timestamp(),
                    p.include_ai as i64,
                    serde_json::to_string(p)?
                ],
            )?;
            tx.commit()?;
            Ok(id)
        })
    }

    /// Stores the chunks in transactions of `BATCH_SIZE` (the lock is released between them) and
    /// marks the run `done` in the last transaction, together with its report numbers.
    pub fn complete_knowledge_run(
        &self,
        run_id: &str,
        records: &[ChunkRecord],
        summary: &RunSummary,
    ) -> StoreResult<()> {
        let batches: Vec<&[ChunkRecord]> = if records.is_empty() {
            vec![&[]]
        } else {
            records.chunks(BATCH_SIZE).collect()
        };
        let last = batches.len() - 1;
        for (i, batch) in batches.into_iter().enumerate() {
            if i > 0 {
                // std's Mutex is not fair: without a pause the writer re-takes the lock at once
                // and starves health writes and stats reads.
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            self.with_conn(|c| {
                let tx = c.transaction()?;
                insert_batch(&tx, run_id, batch)?;
                if i == last {
                    finish_tx(&tx, run_id, summary, Utc::now().timestamp())?;
                }
                tx.commit()?;
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Marks the run `failed` and deletes its chunks (the trigger clears their FTS rows).
    pub fn fail_knowledge_run(&self, run_id: &str, error: &str) -> StoreResult<()> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "DELETE FROM knowledge_chunks WHERE run_id = ?1",
                params![run_id],
            )?;
            tx.execute(
                "UPDATE knowledge_runs SET state = 'failed', error = ?2, finished_at = ?3 WHERE id = ?1",
                params![run_id, error, Utc::now().timestamp()],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Startup recovery: runs left `running` by a dead daemon become `failed`.
    pub fn recover_running_knowledge_runs(&self) -> StoreResult<usize> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "DELETE FROM knowledge_chunks WHERE run_id IN (SELECT id FROM knowledge_runs WHERE state = 'running')",
                [],
            )?;
            let n = tx.execute(
                "UPDATE knowledge_runs SET state = 'failed', error = 'daemon restarted', finished_at = ?1
                 WHERE state = 'running'",
                params![Utc::now().timestamp()],
            )?;
            tx.commit()?;
            Ok(n)
        })
    }

    /// The report of `run_id`, or of the newest run when `None`.
    pub fn latest_report(
        &self,
        project_id: &str,
        run_id: Option<&str>,
    ) -> StoreResult<Option<AuditReport>> {
        self.with_conn(|c| {
            let sql = |filter: &str| {
                format!("SELECT {REPORT_COLS} FROM knowledge_runs WHERE project_id = ?1 {filter} ORDER BY started_at DESC, rowid DESC LIMIT 1")
            };
            let mut rows = match run_id {
                Some(id) => query_reports(c, &sql("AND id = ?2"), &[&project_id, &id])?,
                None => query_reports(c, &sql(""), &[&project_id])?,
            };
            Ok(rows.pop())
        })
    }

    pub fn list_runs(&self, project_id: &str) -> StoreResult<Vec<AuditReport>> {
        self.with_conn(|c| {
            query_reports(
                c,
                &format!("SELECT {REPORT_COLS} FROM knowledge_runs WHERE project_id = ?1 ORDER BY started_at DESC, rowid DESC LIMIT ?2"),
                &[&project_id, &KEEP_RUNS],
            )
        })
    }

    /// Searches the kept chunks of the newest `done` run. AI chunks are returned only when
    /// `include_ai` is set; if that run was indexed without `include_ai` the answer is
    /// `NeedsReindex`, because its AI chunks carry no text.
    pub fn search_knowledge(
        &self,
        project_id: &str,
        q: &str,
        limit: usize,
        include_ai: bool,
    ) -> StoreResult<Vec<SearchHit>> {
        let query = fts_query(q)?;
        self.with_conn(|c| {
            let run: Option<(String, i64)> = c
                .query_row(
                    "SELECT id, include_ai FROM knowledge_runs WHERE project_id = ?1 AND state = 'done'
                     ORDER BY started_at DESC, rowid DESC LIMIT 1",
                    params![project_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((run_id, run_include_ai)) = run else {
                return Ok(Vec::new());
            };
            if include_ai && run_include_ai == 0 {
                return Err(StoreError::NeedsReindex);
            }
            let human_only = if include_ai {
                ""
            } else {
                "AND c.provenance = 'human'"
            };
            let sql = format!(
                "SELECT c.path, c.start_line, c.end_line, c.provenance, bm25(knowledge_fts), c.text
                 FROM knowledge_fts JOIN knowledge_chunks c ON c.id = knowledge_fts.rowid
                 WHERE knowledge_fts MATCH ?1 AND c.run_id = ?2 AND c.outcome = 'kept' {human_only}
                 ORDER BY bm25(knowledge_fts), c.id LIMIT ?3"
            );
            let mut stmt = c.prepare(&sql)?;
            let mut rows = stmt.query(params![query, run_id, limit as i64])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let prov: String = r.get(3)?;
                let text: String = r.get::<_, Option<String>>(5)?.unwrap_or_default();
                out.push(SearchHit {
                    path: r.get(0)?,
                    start_line: r.get(1)?,
                    end_line: r.get(2)?,
                    provenance: Provenance::parse(&prov).ok_or(StoreError::InvalidEnum(prov))?,
                    score: -r.get::<_, f64>(4)?,
                    snippet: text.chars().take(SNIPPET_CHARS).collect(),
                });
            }
            Ok(out)
        })
    }

    /// Records ledger rows for a project, then evicts the oldest beyond `LEDGER_CAP`.
    pub fn record_ledger(
        &self,
        project_id: &str,
        session_id: Option<&str>,
        engine_id: Option<&str>,
        lines: &[(String, i64)],
    ) -> StoreResult<()> {
        self.record_ledger_capped(
            project_id,
            session_id,
            engine_id,
            lines,
            Utc::now().timestamp(),
            LEDGER_CAP,
        )
    }

    pub(crate) fn record_ledger_capped(
        &self,
        project_id: &str,
        session_id: Option<&str>,
        engine_id: Option<&str>,
        lines: &[(String, i64)],
        now: i64,
        cap: usize,
    ) -> StoreResult<()> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            {
                let mut stmt = tx.prepare_cached(
                    "INSERT INTO ai_line_ledger (project_id, path, line_hash, session_id, engine_id, applied_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (project_id, path, line_hash) DO UPDATE SET
                       session_id = excluded.session_id, engine_id = excluded.engine_id, applied_at = excluded.applied_at",
                )?;
                for (path, hash) in lines {
                    stmt.execute(params![project_id, path, hash, session_id, engine_id, now])?;
                }
            }
            tx.execute(
                "DELETE FROM ai_line_ledger WHERE rowid IN (
                   SELECT rowid FROM ai_line_ledger WHERE project_id = ?1
                   ORDER BY applied_at DESC, rowid DESC LIMIT -1 OFFSET ?2)",
                params![project_id, cap as i64],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// All ledger hashes of a project, grouped by path.
    pub fn ledger_for_project(
        &self,
        project_id: &str,
    ) -> StoreResult<HashMap<String, HashSet<i64>>> {
        self.with_conn(|c| {
            let mut stmt =
                c.prepare("SELECT path, line_hash FROM ai_line_ledger WHERE project_id = ?1")?;
            let mut rows = stmt.query(params![project_id])?;
            let mut out: HashMap<String, HashSet<i64>> = HashMap::new();
            while let Some(r) = rows.next()? {
                out.entry(r.get(0)?).or_default().insert(r.get(1)?);
            }
            Ok(out)
        })
    }

    pub fn ledger_row_count(&self, project_id: &str) -> StoreResult<u64> {
        self.with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM ai_line_ledger WHERE project_id = ?1",
                params![project_id],
                |r| r.get::<_, i64>(0),
            )? as u64)
        })
    }
}

#[cfg(test)]
mod tests {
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

    fn index(
        s: &Store,
        pid: &str,
        include_ai: bool,
        records: &[ChunkRecord],
    ) -> StoreResult<String> {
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
            .with_conn(
                |c| Ok(c.query_row("SELECT COUNT(*) FROM knowledge_runs", [], |r| r.get(0))?),
            )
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
}
