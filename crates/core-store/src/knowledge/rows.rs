//! Row helpers for knowledge runs: batch inserts, run completion and report decoding.

use super::*;

pub(super) fn insert_batch(
    tx: &Transaction<'_>,
    run_id: &str,
    batch: &[ChunkRecord],
) -> StoreResult<()> {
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

pub(super) fn finish_tx(
    tx: &Transaction<'_>,
    run_id: &str,
    s: &RunSummary,
    now: i64,
) -> StoreResult<()> {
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

pub(super) const REPORT_COLS: &str =
    "id, state, error, started_at, finished_at, head_commit, git_available,
  files_scanned, files_skipped, chunks_total, kept, duplicates_removed, too_short_removed,
  data_file_removed, secret_removed, ai_authored_excluded, ai_authored_total, human_total,
  basis_json, params_json";

pub(super) fn report_from_row(r: &rusqlite::Row<'_>) -> StoreResult<AuditReport> {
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

pub(super) fn query_reports(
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
