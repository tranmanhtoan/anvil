use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use anvil_protocol::{
    Approval, ApprovalStatus, AutonomyTier, EventKind, Project, Session, SessionEvent,
    SessionStatus, SpecWaveState, SpecWaveTask,
};
use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;
mod cascade;
mod fleet;
mod knowledge;
mod migrations_p2;
mod migrations_p2b;
mod packs;
mod team;
mod tokens;
pub use cascade::{NewGateRun, NewOracleCall, NewRun, RunPatch};
pub use fleet::FleetRow;
pub use knowledge::{BATCH_SIZE, KEEP_RUNS, LEDGER_CAP, RunSummary, fts_query};
pub use packs::{HumanChunk, PackRow, SkillToggle, TrustedKey};
#[cfg(test)]
mod cascade_tests;
#[cfg(test)]
mod tests_p2;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid enum value in database: {0}")]
    InvalidEnum(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("invalid value: {0}")]
    Invalid(String),
    #[error("the latest index run excluded AI chunks; re-run index with include_ai=true")]
    NeedsReindex,
}

pub type StoreResult<T> = Result<T, StoreError>;

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL UNIQUE,
    default_branch TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    parent_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    engine_id TEXT NOT NULL,
    native_session_id TEXT,
    worktree_id TEXT NOT NULL,
    worktree_path TEXT NOT NULL,
    autonomy_tier TEXT NOT NULL DEFAULT 'low',
    status TEXT NOT NULL DEFAULT 'idle',
    budget_limit_usd REAL,
    spent_usd REAL NOT NULL DEFAULT 0.0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    shadow_sha TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_events_session_seq ON events(session_id, seq);

CREATE TABLE IF NOT EXISTS spec_waves (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    spec_path TEXT NOT NULL,
    task_key TEXT NOT NULL,
    depends_on_json TEXT NOT NULL,
    assigned_engine TEXT,
    session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    state TEXT NOT NULL DEFAULT 'pending',
    UNIQUE(project_id, spec_path, task_key)
);
CREATE TABLE IF NOT EXISTS approvals (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    tool_name TEXT NOT NULL,
    category TEXT NOT NULL,
    subject TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    note TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER
);
"#;

/// Ordered schema migrations; entry `i` moves `PRAGMA user_version` from `i` to `i + 1`.
/// Append only, never edit a shipped entry.
const BASE_MIGRATIONS: &[&str] = &[
    // 1: key/value settings (UX tier, default engine, ...).
    "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
];

/// Phase 1, Phase 2 (`migrations_p2.rs`) and Phase 2b (`migrations_p2b.rs`) entries; `user_version` = length.
static MIGRATIONS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    [
        BASE_MIGRATIONS,
        migrations_p2::P2.as_slice(),
        migrations_p2b::P2B.as_slice(),
    ]
    .concat()
});
fn init_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(SCHEMA_SQL)?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(version.max(0) as usize) {
        conn.execute_batch(&format!(
            "BEGIN; {sql} PRAGMA user_version = {}; COMMIT;",
            i + 1
        ))?;
    }
    Ok(())
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        if let Some(parent) = path.as_ref().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Runs `f` with the locked connection; for sibling modules that own their own SQL.
    pub(crate) fn with_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let mut conn = self.conn.lock().expect("store lock");
        f(&mut conn)
    }
    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn create_project(
        &self,
        name: impl Into<String>,
        root_path: impl Into<String>,
        default_branch: impl Into<String>,
    ) -> StoreResult<Project> {
        let project = Project {
            id: Uuid::now_v7().to_string(),
            name: name.into(),
            root_path: root_path.into(),
            default_branch: default_branch.into(),
            created_at: Utc::now(),
        };
        let conn = self.conn.lock().expect("store lock");
        conn.execute(
            "INSERT INTO projects (id, name, root_path, default_branch, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                project.id,
                project.name,
                project.root_path,
                project.default_branch,
                project.created_at.timestamp_millis()
            ],
        )?;
        Ok(project)
    }

    pub fn get_project(&self, id: &str) -> StoreResult<Project> {
        let conn = self.conn.lock().expect("store lock");
        conn.query_row(
            "SELECT id, name, root_path, default_branch, created_at FROM projects WHERE id = ?1",
            params![id],
            row_to_project,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("project {id}")))
    }

    pub fn rename_project(&self, id: &str, name: &str) -> StoreResult<Project> {
        {
            let conn = self.conn.lock().expect("store lock");
            let n = conn.execute(
                "UPDATE projects SET name = ?1 WHERE id = ?2",
                params![name, id],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("project {id}")));
            }
        }
        self.get_project(id)
    }
    pub fn set_project_root(&self, id: &str, root_path: &str) -> StoreResult<Project> {
        {
            let conn = self.conn.lock().expect("store lock");
            let n = conn.execute(
                "UPDATE projects SET root_path = ?1 WHERE id = ?2",
                params![root_path, id],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("project {id}")));
            }
        }
        self.get_project(id)
    }
    /// Removes the project record; its sessions, events and approvals go with it (cascade).
    pub fn delete_project(&self, id: &str) -> StoreResult<()> {
        let conn = self.conn.lock().expect("store lock");
        let n = conn.execute("DELETE FROM projects WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("project {id}")));
        }
        Ok(())
    }
    pub fn list_projects(&self) -> StoreResult<Vec<Project>> {
        let conn = self.conn.lock().expect("store lock");
        let mut stmt = conn.prepare(
            "SELECT id, name, root_path, default_branch, created_at FROM projects ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_project)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_session(
        &self,
        project_id: &str,
        parent_session_id: Option<&str>,
        engine_id: &str,
        worktree_id: &str,
        worktree_path: &str,
        autonomy_tier: AutonomyTier,
        budget_limit_usd: Option<f64>,
    ) -> StoreResult<Session> {
        let session = Session {
            id: Uuid::now_v7().to_string(),
            project_id: project_id.to_string(),
            parent_session_id: parent_session_id.map(str::to_string),
            engine_id: engine_id.to_string(),
            native_session_id: None,
            worktree_id: worktree_id.to_string(),
            worktree_path: worktree_path.to_string(),
            autonomy_tier,
            status: SessionStatus::Idle,
            budget_limit_usd,
            spent_usd: 0.0,
            created_at: Utc::now(),
        };
        let conn = self.conn.lock().expect("store lock");
        conn.execute(
            "INSERT INTO sessions (
                id, project_id, parent_session_id, engine_id, native_session_id,
                worktree_id, worktree_path, autonomy_tier, status, budget_limit_usd,
                spent_usd, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                session.id,
                session.project_id,
                session.parent_session_id,
                session.engine_id,
                session.native_session_id,
                session.worktree_id,
                session.worktree_path,
                session.autonomy_tier.as_str(),
                session.status.as_str(),
                session.budget_limit_usd,
                session.spent_usd,
                session.created_at.timestamp_millis()
            ],
        )?;
        Ok(session)
    }

    pub fn get_session(&self, id: &str) -> StoreResult<Session> {
        let conn = self.conn.lock().expect("store lock");
        conn.query_row(
            "SELECT id, project_id, parent_session_id, engine_id, native_session_id,
                    worktree_id, worktree_path, autonomy_tier, status, budget_limit_usd,
                    spent_usd, created_at
             FROM sessions WHERE id = ?1",
            params![id],
            row_to_session,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("session {id}")))
    }

    pub fn list_sessions(&self, project_id: Option<&str>) -> StoreResult<Vec<Session>> {
        let conn = self.conn.lock().expect("store lock");
        let mut out = Vec::new();
        if let Some(pid) = project_id {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, parent_session_id, engine_id, native_session_id,
                        worktree_id, worktree_path, autonomy_tier, status, budget_limit_usd,
                        spent_usd, created_at
                 FROM sessions WHERE project_id = ?1 ORDER BY created_at DESC",
            )?;
            for row in stmt.query_map(params![pid], row_to_session)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, parent_session_id, engine_id, native_session_id,
                        worktree_id, worktree_path, autonomy_tier, status, budget_limit_usd,
                        spent_usd, created_at
                 FROM sessions ORDER BY created_at DESC",
            )?;
            for row in stmt.query_map([], row_to_session)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn update_session_status(&self, id: &str, status: SessionStatus) -> StoreResult<()> {
        let conn = self.conn.lock().expect("store lock");
        let changed = conn.execute(
            "UPDATE sessions SET status = ?1 WHERE id = ?2",
            params![status.as_str(), id],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("session {id}")));
        }
        Ok(())
    }

    pub fn add_session_spend(&self, id: &str, delta_usd: f64) -> StoreResult<f64> {
        let conn = self.conn.lock().expect("store lock");
        conn.execute(
            "UPDATE sessions SET spent_usd = spent_usd + ?1 WHERE id = ?2",
            params![delta_usd, id],
        )?;
        let spent: f64 = conn
            .query_row(
                "SELECT spent_usd FROM sessions WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("session {id}")))?;
        Ok(spent)
    }

    pub fn append_event(
        &self,
        session_id: &str,
        kind: EventKind,
        payload: Value,
        shadow_sha: Option<&str>,
    ) -> StoreResult<SessionEvent> {
        let created_at = Utc::now();
        let payload_json = serde_json::to_string(&payload)?;
        let conn = self.conn.lock().expect("store lock");
        conn.execute(
            "INSERT INTO events (session_id, kind, payload_json, shadow_sha, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                session_id,
                kind.as_str(),
                payload_json,
                shadow_sha,
                created_at.timestamp_millis()
            ],
        )?;
        let seq = conn.last_insert_rowid();
        Ok(SessionEvent {
            seq,
            session_id: session_id.to_string(),
            kind,
            payload,
            shadow_sha: shadow_sha.map(str::to_string),
            created_at,
        })
    }

    pub fn list_events(&self, session_id: &str, after_seq: i64) -> StoreResult<Vec<SessionEvent>> {
        let conn = self.conn.lock().expect("store lock");
        let mut stmt = conn.prepare(
            "SELECT seq, session_id, kind, payload_json, shadow_sha, created_at
             FROM events WHERE session_id = ?1 AND seq > ?2 ORDER BY seq ASC",
        )?;
        let mut out = Vec::new();
        for row in stmt.query_map(params![session_id, after_seq], row_to_event)? {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn latest_shadow_sha(&self, session_id: &str) -> StoreResult<Option<String>> {
        let conn = self.conn.lock().expect("store lock");
        let sha = conn
            .query_row(
                "SELECT shadow_sha FROM events
                 WHERE session_id = ?1 AND shadow_sha IS NOT NULL
                 ORDER BY seq DESC LIMIT 1",
                params![session_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(sha)
    }

    pub fn get_setting(&self, key: &str) -> StoreResult<Option<String>> {
        let conn = self.conn.lock().expect("store lock");
        Ok(conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> StoreResult<()> {
        let conn = self.conn.lock().expect("store lock");
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn create_approval(
        &self,
        session_id: &str,
        tool_name: &str,
        category: &str,
        subject: &str,
    ) -> StoreResult<Approval> {
        let approval = Approval {
            id: Uuid::now_v7().to_string(),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            category: category.to_string(),
            subject: subject.to_string(),
            status: ApprovalStatus::Pending,
            note: None,
            created_at: Utc::now(),
            resolved_at: None,
        };
        let conn = self.conn.lock().expect("store lock");
        conn.execute(
            "INSERT INTO approvals (id, session_id, tool_name, category, subject, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6)",
            params![
                approval.id,
                approval.session_id,
                approval.tool_name,
                approval.category,
                approval.subject,
                approval.created_at.timestamp_millis()
            ],
        )?;
        Ok(approval)
    }

    pub fn get_approval(&self, id: &str) -> StoreResult<Approval> {
        let conn = self.conn.lock().expect("store lock");
        conn.query_row(
            &format!("{APPROVAL_SELECT} WHERE id = ?1"),
            params![id],
            row_to_approval,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("approval {id}")))
    }

    pub fn list_approvals(&self, status: Option<ApprovalStatus>) -> StoreResult<Vec<Approval>> {
        let conn = self.conn.lock().expect("store lock");
        let mut stmt = conn.prepare(&format!(
            "{APPROVAL_SELECT} WHERE (?1 IS NULL OR status = ?1) ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map(params![status.map(ApprovalStatus::as_str)], row_to_approval)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Resolves a pending approval. Returns `Ok(None)` if it was already resolved.
    pub fn resolve_approval(
        &self,
        id: &str,
        approve: bool,
        note: Option<&str>,
    ) -> StoreResult<Option<Approval>> {
        let status = if approve { "approved" } else { "denied" };
        let changed = {
            let conn = self.conn.lock().expect("store lock");
            conn.execute(
                "UPDATE approvals SET status = ?2, note = ?3, resolved_at = ?4
                 WHERE id = ?1 AND status = 'pending'",
                params![id, status, note, Utc::now().timestamp_millis()],
            )?
        };
        if changed == 0 {
            self.get_approval(id)?;
            return Ok(None);
        }
        self.get_approval(id).map(Some)
    }
    /// Denies every pending approval. Called when the daemon starts: the turns that were
    /// waiting on them died with the previous process, so nobody can act on them any more.
    pub fn abandon_pending_approvals(&self) -> StoreResult<usize> {
        let conn = self.conn.lock().expect("store lock");
        Ok(conn.execute(
            "UPDATE approvals SET status = 'denied', note = 'abandoned: daemon restarted', resolved_at = ?1
             WHERE status = 'pending'",
            params![Utc::now().timestamp_millis()],
        )?)
    }

    pub fn upsert_spec_wave(&self, task: &SpecWaveTask) -> StoreResult<()> {
        let depends_json = serde_json::to_string(&task.depends_on)?;
        let conn = self.conn.lock().expect("store lock");
        conn.execute(
            "INSERT INTO spec_waves (id, project_id, spec_path, task_key, depends_on_json, assigned_engine, session_id, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(project_id, spec_path, task_key) DO UPDATE SET
               depends_on_json = excluded.depends_on_json,
               assigned_engine = excluded.assigned_engine,
               session_id = excluded.session_id,
               state = excluded.state",
            params![
                task.id,
                task.project_id,
                task.spec_path,
                task.task_key,
                depends_json,
                task.assigned_engine,
                task.session_id,
                task.state.as_str()
            ],
        )?;
        Ok(())
    }

    pub fn list_spec_waves(&self, project_id: &str) -> StoreResult<Vec<SpecWaveTask>> {
        let conn = self.conn.lock().expect("store lock");
        let mut stmt = conn.prepare(
            "SELECT id, project_id, spec_path, task_key, depends_on_json, assigned_engine, session_id, state
             FROM spec_waves WHERE project_id = ?1 ORDER BY spec_path, task_key",
        )?;
        let mut out = Vec::new();
        for row in stmt.query_map(params![project_id], row_to_spec_wave)? {
            out.push(row?);
        }
        Ok(out)
    }
}

fn ts_ms_to_utc(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
}

const APPROVAL_SELECT: &str = "SELECT id, session_id, tool_name, category, subject, status, note, created_at, resolved_at FROM approvals";

fn row_to_approval(row: &rusqlite::Row<'_>) -> rusqlite::Result<Approval> {
    let status: String = row.get(5)?;
    let resolved: Option<i64> = row.get(8)?;
    Ok(Approval {
        id: row.get(0)?,
        session_id: row.get(1)?,
        tool_name: row.get(2)?,
        category: row.get(3)?,
        subject: row.get(4)?,
        status: ApprovalStatus::parse(&status).unwrap_or(ApprovalStatus::Pending),
        note: row.get(6)?,
        created_at: ts_ms_to_utc(row.get(7)?),
        resolved_at: resolved.map(ts_ms_to_utc),
    })
}
fn row_to_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        root_path: row.get(2)?,
        default_branch: row.get(3)?,
        created_at: ts_ms_to_utc(row.get(4)?),
    })
}

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    let autonomy_str: String = row.get(7)?;
    let status_str: String = row.get(8)?;
    let autonomy_tier = AutonomyTier::parse(&autonomy_str).unwrap_or(AutonomyTier::Low);
    let status = SessionStatus::parse(&status_str).unwrap_or(SessionStatus::Idle);
    Ok(Session {
        id: row.get(0)?,
        project_id: row.get(1)?,
        parent_session_id: row.get(2)?,
        engine_id: row.get(3)?,
        native_session_id: row.get(4)?,
        worktree_id: row.get(5)?,
        worktree_path: row.get(6)?,
        autonomy_tier,
        status,
        budget_limit_usd: row.get(9)?,
        spent_usd: row.get(10)?,
        created_at: ts_ms_to_utc(row.get(11)?),
    })
}

fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionEvent> {
    let kind_str: String = row.get(2)?;
    let payload_str: String = row.get(3)?;
    let kind = EventKind::parse(&kind_str).unwrap_or(EventKind::Error);
    let payload: Value = serde_json::from_str(&payload_str).unwrap_or(Value::Null);
    Ok(SessionEvent {
        seq: row.get(0)?,
        session_id: row.get(1)?,
        kind,
        payload,
        shadow_sha: row.get(4)?,
        created_at: ts_ms_to_utc(row.get(5)?),
    })
}

fn row_to_spec_wave(row: &rusqlite::Row<'_>) -> rusqlite::Result<SpecWaveTask> {
    let depends_str: String = row.get(4)?;
    let state_str: String = row.get(7)?;
    let depends_on: Vec<String> = serde_json::from_str(&depends_str).unwrap_or_default();
    let state = SpecWaveState::parse(&state_str).unwrap_or(SpecWaveState::Pending);
    Ok(SpecWaveTask {
        id: row.get(0)?,
        project_id: row.get(1)?,
        spec_path: row.get(2)?,
        task_key: row.get(3)?,
        depends_on,
        assigned_engine: row.get(5)?,
        session_id: row.get(6)?,
        state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn abandoning_pending_approvals_leaves_resolved_ones_alone() {
        let store = Store::open_in_memory().unwrap();
        let p = store.create_project("p", "/tmp/p", "main").unwrap();
        let s = store
            .create_session(
                &p.id,
                None,
                "mock",
                "wt",
                "/tmp/wt",
                AutonomyTier::Low,
                None,
            )
            .unwrap();
        let open = store.create_approval(&s.id, "t", "fs_write", "a").unwrap();
        let done = store.create_approval(&s.id, "t", "fs_write", "b").unwrap();
        store.resolve_approval(&done.id, true, None).unwrap();
        assert_eq!(store.abandon_pending_approvals().unwrap(), 1);
        let after = store.get_approval(&open.id).unwrap();
        assert_eq!(after.status, ApprovalStatus::Denied);
        assert_eq!(after.note.as_deref(), Some("abandoned: daemon restarted"));
        assert_eq!(
            store.get_approval(&done.id).unwrap().status,
            ApprovalStatus::Approved
        );
        assert_eq!(store.abandon_pending_approvals().unwrap(), 0);
    }

    #[test]
    fn persists_session_dag_and_events() {
        let store = Store::open_in_memory().expect("in-memory store");
        let proj = store
            .create_project("demo", "/tmp/demo", "main")
            .expect("create project");
        let root = store
            .create_session(
                &proj.id,
                None,
                "local",
                "wt-1",
                "/tmp/wt-1",
                AutonomyTier::Low,
                Some(2.5),
            )
            .expect("root session");
        let child = store
            .create_session(
                &proj.id,
                Some(&root.id),
                "kiro",
                "wt-2",
                "/tmp/wt-2",
                AutonomyTier::Medium,
                None,
            )
            .expect("forked session");
        assert_eq!(child.parent_session_id.as_deref(), Some(root.id.as_str()));

        let ev1 = store
            .append_event(
                &root.id,
                EventKind::TurnStart,
                json!({"prompt": "hi"}),
                Some("abc123"),
            )
            .expect("ev1");
        let ev2 = store
            .append_event(
                &root.id,
                EventKind::TurnComplete,
                json!({"ok": true}),
                Some("def456"),
            )
            .expect("ev2");
        assert!(ev2.seq > ev1.seq);
        assert_eq!(
            store.latest_shadow_sha(&root.id).unwrap().as_deref(),
            Some("def456")
        );

        let spent = store.add_session_spend(&root.id, 0.42).expect("spend");
        assert!((spent - 0.42).abs() < 1e-9);
    }

    #[test]
    fn wal_persistence_survives_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("anvil.db");
        {
            let store = Store::open(&db).expect("open");
            store
                .create_project("alpha", "/repo/alpha", "main")
                .expect("create");
        }
        let reopened = Store::open(&db).expect("reopen");
        let projects = reopened.list_projects().expect("list");
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].name, "alpha");
    }

    #[test]
    fn migrations_run_once_and_settings_persist() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("anvil.db");
        {
            let store = Store::open(&db).unwrap();
            assert_eq!(store.get_setting("ux_tier").unwrap(), None);
            store.set_setting("ux_tier", "2").unwrap();
            store.set_setting("ux_tier", "3").unwrap();
        }
        let store = Store::open(&db).unwrap();
        assert_eq!(store.get_setting("ux_tier").unwrap().as_deref(), Some("3"));
        let conn = store.conn.lock().unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len() as i64);
    }
}
