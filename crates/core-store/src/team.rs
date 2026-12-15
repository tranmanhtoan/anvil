//! Team roster, engine health, per-engine statistics, failover log and failover settings.

use anvil_protocol::{
    EngineHealth, EngineStats, FailoverMode, FailoverRecord, FailureClass, HealthStatus,
    RosterEntry, TaskSummary, TaskType, TeamRole, TeamSettings, TeamSettingsPatch,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{Store, StoreError, StoreResult};

const DAY_S: i64 = 86_400;
const KEEP_KNOWLEDGE_RUNS: i64 = 5;
const MODE_KEY: &str = "team.failover.mode";
const THRESHOLD_KEY: &str = "team.failover.fail_threshold";
const DEPTH_KEY: &str = "team.failover.max_depth";
const LOCAL_TO_CLOUD_KEY: &str = "team.failover.allow_local_to_cloud";

fn roster_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, bool, i64, i64)> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get::<_, i64>(2)? != 0,
        r.get(3)?,
        r.get(4)?,
    ))
}

fn to_roster(row: (String, String, bool, i64, i64)) -> StoreResult<RosterEntry> {
    let role = TeamRole::parse(&row.1).ok_or_else(|| StoreError::InvalidEnum(row.1.clone()))?;
    Ok(RosterEntry {
        engine_id: row.0,
        role,
        enabled: row.2,
        priority: row.3,
        created_at: row.4,
    })
}

fn read_health(tx: &Transaction<'_>, engine: &str) -> StoreResult<EngineHealth> {
    let row = tx
        .query_row(
            "SELECT status, consecutive_failures, cooldown_until, down_count, last_error_class
             FROM engine_health WHERE engine_id = ?1",
            params![engine],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((status, failures, cooldown_until, down_count, class)) = row else {
        return Ok(EngineHealth::default());
    };
    Ok(EngineHealth {
        status: HealthStatus::parse(&status)
            .filter(|s| *s != HealthStatus::Probation)
            .ok_or(StoreError::InvalidEnum(status))?,
        consecutive_failures: failures.max(0) as u32,
        cooldown_until,
        down_count: down_count.max(0) as u32,
        last_error_class: class.as_deref().and_then(FailureClass::parse),
    })
}

fn write_health(tx: &Transaction<'_>, engine: &str, h: &EngineHealth, now: i64) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO engine_health
           (engine_id, status, consecutive_failures, cooldown_until, down_count, last_error_class, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(engine_id) DO UPDATE SET
           status = excluded.status, consecutive_failures = excluded.consecutive_failures,
           cooldown_until = excluded.cooldown_until, down_count = excluded.down_count,
           last_error_class = excluded.last_error_class, updated_at = excluded.updated_at",
        params![
            engine,
            h.status.as_str(),
            h.consecutive_failures,
            h.cooldown_until,
            h.down_count,
            h.last_error_class.map(|c| c.as_str()),
            now
        ],
    )?;
    Ok(())
}

fn validate(s: &TeamSettings) -> StoreResult<()> {
    if !(2..=10).contains(&s.fail_threshold) {
        return Err(StoreError::Invalid(
            "fail_threshold must be between 2 and 10".into(),
        ));
    }
    if !(1..=3).contains(&s.max_depth) {
        return Err(StoreError::Invalid(
            "max_depth must be between 1 and 3".into(),
        ));
    }
    Ok(())
}

fn read_settings(tx: &Transaction<'_>) -> StoreResult<TeamSettings> {
    let get = |key: &str| -> StoreResult<Option<String>> {
        Ok(tx
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    };
    let mut s = TeamSettings::default();
    if let Some(v) = get(MODE_KEY)? {
        s.failover_mode = if v == "off" {
            FailoverMode::Off
        } else {
            FailoverMode::Auto
        };
    }
    if let Some(v) = get(THRESHOLD_KEY)?.and_then(|v| v.parse().ok()) {
        s.fail_threshold = v;
    }
    if let Some(v) = get(DEPTH_KEY)?.and_then(|v| v.parse().ok()) {
        s.max_depth = v;
    }
    if let Some(v) = get(LOCAL_TO_CLOUD_KEY)? {
        s.allow_local_to_cloud = v == "true";
    }
    Ok(s)
}

impl Store {
    /// Adds or updates a roster entry. Absent `enabled`/`priority` keep the stored values (defaults
    /// `true` and `100` for a new entry). A second `lead` is a [`StoreError::Conflict`].
    pub fn put_roster(
        &self,
        engine: &str,
        role: TeamRole,
        enabled: Option<bool>,
        priority: Option<i64>,
        now: i64,
    ) -> StoreResult<RosterEntry> {
        if let Some(p) = priority {
            if !(0..=1000).contains(&p) {
                return Err(StoreError::Invalid(
                    "priority must be between 0 and 1000".into(),
                ));
            }
        }
        self.with_conn(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if role == TeamRole::Lead {
                let lead: Option<String> = tx
                    .query_row("SELECT engine_id FROM team_roster WHERE role = 'lead'", [], |r| r.get(0))
                    .optional()?;
                if let Some(other) = lead.filter(|l| l != engine) {
                    return Err(StoreError::Conflict(format!(
                        "'{other}' is already the lead; change or remove it first"
                    )));
                }
            }
            tx.execute(
                "INSERT INTO team_roster (engine_id, role, enabled, priority, created_at)
                 VALUES (?1, ?2, COALESCE(?3, 1), COALESCE(?4, 100), ?5)
                 ON CONFLICT(engine_id) DO UPDATE SET role = excluded.role,
                   enabled = COALESCE(?3, enabled), priority = COALESCE(?4, priority)",
                params![engine, role.as_str(), enabled.map(i64::from), priority, now],
            )?;
            let row = tx.query_row(
                "SELECT engine_id, role, enabled, priority, created_at FROM team_roster WHERE engine_id = ?1",
                params![engine],
                roster_from_row,
            )?;
            tx.commit()?;
            to_roster(row)
        })
    }

    pub fn remove_roster(&self, engine: &str) -> StoreResult<()> {
        self.with_conn(|c| {
            let n = c.execute(
                "DELETE FROM team_roster WHERE engine_id = ?1",
                params![engine],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("roster entry {engine}")));
            }
            Ok(())
        })
    }

    pub fn list_roster(&self) -> StoreResult<Vec<RosterEntry>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT engine_id, role, enabled, priority, created_at FROM team_roster ORDER BY engine_id",
            )?;
            let rows = stmt
                .query_map([], roster_from_row)?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter().map(to_roster).collect()
        })
    }

    /// Stored health of one engine; the default (healthy) state when it has no row.
    pub fn get_health(&self, engine: &str) -> StoreResult<EngineHealth> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            read_health(&tx, engine)
        })
    }

    /// Reads, transforms and writes one engine's health in a `BEGIN IMMEDIATE` transaction, so
    /// concurrent turns cannot lose an update.
    pub fn update_health(
        &self,
        engine: &str,
        now: i64,
        f: impl FnOnce(EngineHealth) -> EngineHealth,
    ) -> StoreResult<EngineHealth> {
        self.with_conn(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let next = f(read_health(&tx, engine)?);
            write_health(&tx, engine, &next, now)?;
            tx.commit()?;
            Ok(next)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_stat(
        &self,
        engine: &str,
        session_id: Option<&str>,
        task_type: TaskType,
        done: bool,
        latency_ms: i64,
        cost_usd: f64,
        finished_at: i64,
    ) -> StoreResult<i64> {
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO engine_task_stats
                   (engine_id, session_id, task_type, outcome, latency_ms, cost_usd, finished_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    engine,
                    session_id,
                    task_type.as_str(),
                    if done { "done" } else { "failed" },
                    latency_ms.max(0),
                    cost_usd,
                    finished_at
                ],
            )?;
            Ok(c.last_insert_rowid())
        })
    }
    /// Marks one statistics row with its gate verdict.
    pub fn set_task_gate(&self, id: i64, passed: bool) -> StoreResult<()> {
        self.with_conn(|c| {
            let n = c.execute(
                "UPDATE engine_task_stats SET gate = ?2 WHERE id = ?1",
                params![id, if passed { "passed" } else { "failed" }],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("stats row {id}")));
            }
            Ok(())
        })
    }

    /// Counts, mean and nearest-rank p95 latency, and total cost for rows finished at or after
    /// `since` (unix seconds). An empty window gives zeros.
    pub fn engine_stats(&self, engine: &str, since: i64) -> StoreResult<EngineStats> {
        self.with_conn(|c| {
            let (done, failed, cost, gate_passed, gate_failed): (i64, i64, f64, i64, i64) = c
                .query_row(
                "SELECT COALESCE(SUM(outcome = 'done'), 0), COALESCE(SUM(outcome = 'failed'), 0),
                        COALESCE(SUM(cost_usd), 0.0), COALESCE(SUM(gate = 'passed'), 0),
                        COALESCE(SUM(gate = 'failed'), 0)
                 FROM engine_task_stats WHERE engine_id = ?1 AND finished_at >= ?2",
                params![engine, since],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
            let mut stmt = c.prepare(
                "SELECT latency_ms FROM engine_task_stats
                 WHERE engine_id = ?1 AND finished_at >= ?2 ORDER BY latency_ms",
            )?;
            let lat = stmt
                .query_map(params![engine, since], |r| r.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            let n = lat.len();
            let (mean, p95) = if n == 0 {
                (0, 0)
            } else {
                let sum: i64 = lat.iter().sum();
                let rank = (n * 95).div_ceil(100).max(1);
                ((sum as f64 / n as f64).round() as u64, lat[rank - 1] as u64)
            };
            Ok(EngineStats {
                done: done as u64,
                failed: failed as u64,
                mean_latency_ms: mean,
                p95_latency_ms: p95,
                cost_usd: cost,
                gate_passed: gate_passed as u64,
                gate_failed: gate_failed as u64,
            })
        })
    }

    /// The newest statistics rows of one engine as `(task_type, outcome)` pairs, newest first.
    pub fn recent_stats(&self, engine: &str, limit: u32) -> StoreResult<Vec<(String, String)>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT task_type, outcome FROM engine_task_stats
                 WHERE engine_id = ?1 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![engine, limit], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    pub fn insert_failover(
        &self,
        from_session_id: &str,
        to_session_id: &str,
        from_engine: &str,
        to_engine: &str,
        reason: &str,
        created_at: i64,
    ) -> StoreResult<()> {
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO failovers (from_session_id, to_session_id, from_engine, to_engine, reason, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![from_session_id, to_session_id, from_engine, to_engine, reason, created_at],
            )?;
            Ok(())
        })
    }

    /// Newest first.
    pub fn list_failovers(&self, limit: u32) -> StoreResult<Vec<FailoverRecord>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT id, from_session_id, to_session_id, from_engine, to_engine, reason, created_at
                 FROM failovers ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = stmt
                .query_map(params![limit], |r| {
                    Ok(FailoverRecord {
                        id: r.get(0)?,
                        from_session_id: r.get(1)?,
                        to_session_id: r.get(2)?,
                        from_engine: r.get(3)?,
                        to_engine: r.get(4)?,
                        reason: r.get(5)?,
                        created_at: r.get(6)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Deletes statistics older than 30 days and keeps the 5 newest knowledge runs per project
    /// (their chunks go by cascade, and the `AFTER DELETE` trigger clears the FTS rows).
    pub fn prune_retention(&self, now: i64) -> StoreResult<()> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "DELETE FROM engine_task_stats WHERE finished_at < ?1",
                params![now - 30 * DAY_S],
            )?;
            tx.execute(
                "DELETE FROM knowledge_runs WHERE id IN (
                   SELECT id FROM (
                     SELECT id, ROW_NUMBER() OVER (PARTITION BY project_id ORDER BY started_at DESC, rowid DESC) AS rn
                     FROM knowledge_runs) WHERE rn > ?1)",
                params![KEEP_KNOWLEDGE_RUNS],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Router input: results per engine and task type for rows finished at or after `since`.
    /// Ordered by engine then task type.
    pub fn engine_task_summary(&self, since: i64) -> StoreResult<Vec<TaskSummary>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT engine_id, task_type,
                        SUM(outcome = 'done' AND COALESCE(gate, '') <> 'failed'),
                        SUM(outcome = 'failed' OR COALESCE(gate, '') = 'failed'),
                        AVG(latency_ms), AVG(cost_usd)
                 FROM engine_task_stats WHERE finished_at >= ?1
                 GROUP BY engine_id, task_type ORDER BY engine_id, task_type",
            )?;
            let rows = stmt
                .query_map(params![since], |r| {
                    Ok(TaskSummary {
                        engine_id: r.get(0)?,
                        task_type: r.get(1)?,
                        done: r.get::<_, i64>(2)?.max(0) as u64,
                        failed: r.get::<_, i64>(3)?.max(0) as u64,
                        mean_latency_ms: r.get(4)?,
                        mean_cost_usd: r.get(5)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }
    /// Wipes all per-engine statistics (user request).
    pub fn clear_stats(&self) -> StoreResult<()> {
        self.with_conn(|c| {
            c.execute("DELETE FROM engine_task_stats", [])?;
            Ok(())
        })
    }

    pub fn team_settings(&self) -> StoreResult<TeamSettings> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            read_settings(&tx)
        })
    }

    /// Merges `patch` into the stored settings (absent keys keep their value), validates the
    /// result and returns it.
    pub fn update_team_settings(&self, patch: &TeamSettingsPatch) -> StoreResult<TeamSettings> {
        self.with_conn(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut s = read_settings(&tx)?;
            if let Some(v) = patch.failover_mode {
                s.failover_mode = v;
            }
            if let Some(v) = patch.fail_threshold {
                s.fail_threshold = v;
            }
            if let Some(v) = patch.max_depth {
                s.max_depth = v;
            }
            if let Some(v) = patch.allow_local_to_cloud {
                s.allow_local_to_cloud = v;
            }
            validate(&s)?;
            let mode = if s.failover_mode == FailoverMode::Off {
                "off"
            } else {
                "auto"
            };
            let pairs = [
                (MODE_KEY, mode.to_string()),
                (THRESHOLD_KEY, s.fail_threshold.to_string()),
                (DEPTH_KEY, s.max_depth.to_string()),
                (LOCAL_TO_CLOUD_KEY, s.allow_local_to_cloud.to_string()),
            ];
            for (k, v) in pairs {
                tx.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![k, v],
                )?;
            }
            tx.commit()?;
            Ok(s)
        })
    }
}

#[cfg(test)]
mod tests;
