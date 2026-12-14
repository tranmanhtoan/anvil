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

mod rows;
use rows::*;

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
mod tests;
