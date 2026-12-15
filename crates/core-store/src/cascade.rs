//! Phase 2b cascade store: settings, adopted gates, runs, gate runs and the egress audit.
use anvil_protocol::{
    CascadeGateRun, CascadeRunView, CascadeSettings, CascadeSettingsPatch, CascadeState,
    Escalation, FailingTrace, GateConfig, GateOutcome, OracleCall, ProjectGate, StepResult,
    Verdict,
};
use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::{Store, StoreError, StoreResult};

/// A new run row. The partial unique index rejects a second `running` run for one session.
pub struct NewRun<'a> {
    pub id: &'a str,
    pub session_id: &'a str,
    pub project_id: &'a str,
    pub engine_id: &'a str,
    pub task_type: &'a str,
    pub threshold: u8,
    pub base_sha: &'a str,
    pub started_at: i64,
}

/// Changes to a run; `None` keeps the stored value. A `Some(None)` clears nothing: runs only gain data.
#[derive(Default)]
pub struct RunPatch<'a> {
    pub state: Option<CascadeState>,
    pub verdict: Option<Verdict>,
    pub reason: Option<&'a str>,
    pub gate_failures: Option<u8>,
    pub oracle_engine: Option<&'a str>,
    pub child_session_id: Option<&'a str>,
    /// `(json, sha256, bytes)`.
    pub packet: Option<(&'a str, &'a str, u64)>,
    pub finished_at: Option<i64>,
}

pub struct NewGateRun<'a> {
    pub run_id: &'a str,
    pub seq: u32,
    pub session_id: &'a str,
    pub result: GateOutcome,
    pub failed_step: Option<&'a str>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub steps: &'a [StepResult],
    pub trace: Option<&'a FailingTrace>,
    pub stats_row_id: Option<i64>,
    pub gate_inputs_changed: bool,
    pub started_at: i64,
}

pub struct NewOracleCall<'a> {
    pub kind: &'a str,
    pub run_id: Option<&'a str>,
    pub session_id: &'a str,
    pub child_session_id: Option<&'a str>,
    pub withheld_files: &'a [String],
    pub oracle_engine: &'a str,
    pub vendor: &'a str,
    pub locality: &'a str,
    pub consent: &'a str,
    pub packet_sha256: &'a str,
    pub packet_bytes: u64,
    pub created_at: i64,
}

fn bad(msg: &str) -> StoreError {
    StoreError::Invalid(msg.into())
}

fn validate(s: &CascadeSettings) -> StoreResult<()> {
    if !(1..=5).contains(&s.threshold) {
        return Err(bad("threshold must be 1-5"));
    }
    if !(4096..=131_072).contains(&s.max_packet_bytes) {
        return Err(bad("max_packet_bytes must be 4096-131072"));
    }
    if !(s.oracle_budget_usd > 0.0 && s.oracle_budget_usd <= 100.0) {
        return Err(bad("oracle_budget_usd must be above 0 and at most 100"));
    }
    if !(1..=5).contains(&s.max_oracle_calls_per_turn) {
        return Err(bad("max_oracle_calls_per_turn must be 1-5"));
    }
    if !(30..=3600).contains(&s.oracle_timeout_s) {
        return Err(bad("oracle_timeout_s must be 30-3600"));
    }
    Ok(())
}

fn read_settings(tx: &Transaction<'_>) -> StoreResult<CascadeSettings> {
    let get = |k: &str| -> StoreResult<Option<String>> {
        Ok(tx
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![format!("cascade.{k}")],
                |r| r.get(0),
            )
            .optional()?)
    };
    let mut s = CascadeSettings::default();
    if let Some(v) = get("enabled")? {
        s.enabled = v == "true";
    }
    if let Some(v) = get("threshold")?.and_then(|v| v.parse().ok()) {
        s.threshold = v;
    }
    if let Some(v) = get("escalation")? {
        s.escalation = if v == "auto" {
            Escalation::Auto
        } else {
            Escalation::Manual
        };
    }
    if let Some(v) = get("allow_cloud")? {
        s.allow_cloud = v == "true";
    }
    s.oracle_engine = get("oracle_engine")?.filter(|v| !v.is_empty());
    if let Some(v) = get("oracle_budget_usd")?.and_then(|v| v.parse().ok()) {
        s.oracle_budget_usd = v;
    }
    if let Some(v) = get("max_packet_bytes")?.and_then(|v| v.parse().ok()) {
        s.max_packet_bytes = v;
    }
    if let Some(v) = get("max_oracle_calls_per_turn")?.and_then(|v| v.parse().ok()) {
        s.max_oracle_calls_per_turn = v;
    }
    if let Some(v) = get("oracle_timeout_s")?.and_then(|v| v.parse().ok()) {
        s.oracle_timeout_s = v;
    }
    Ok(s)
}

fn run_from_row(r: &Row<'_>) -> rusqlite::Result<(CascadeRunView, Option<String>, Option<String>)> {
    Ok((
        CascadeRunView {
            id: r.get(0)?,
            session_id: r.get(1)?,
            project_id: r.get(2)?,
            engine_id: r.get(3)?,
            task_type: r.get(4)?,
            state: CascadeState::Running,
            verdict: None,
            reason: r.get(7)?,
            threshold: r.get::<_, i64>(8)? as u8,
            gate_failures: r.get::<_, i64>(9)? as u8,
            base_sha: r.get(10)?,
            oracle_engine: r.get(11)?,
            child_session_id: r.get(12)?,
            packet_sha256: r.get(13)?,
            packet_bytes: r.get::<_, Option<i64>>(14)?.map(|b| b as u64),
            packet: None,
            started_at: r.get(15)?,
            finished_at: r.get(16)?,
            gate_runs: Vec::new(),
        },
        r.get(5)?,
        r.get(6)?,
    ))
}

const RUN_COLS: &str = "id, session_id, project_id, engine_id, task_type, state, verdict, reason, threshold,
    gate_failures, base_sha, oracle_engine, child_session_id, packet_sha256, packet_bytes, started_at, finished_at";

fn finish_run(
    raw: (CascadeRunView, Option<String>, Option<String>),
) -> StoreResult<CascadeRunView> {
    let (mut v, state, verdict) = raw;
    let state = state.unwrap_or_default();
    v.state = CascadeState::parse(&state).ok_or(StoreError::InvalidEnum(state))?;
    v.verdict = match verdict {
        Some(s) => Some(Verdict::parse(&s).ok_or(StoreError::InvalidEnum(s))?),
        None => None,
    };
    Ok(v)
}

impl Store {
    pub fn cascade_settings(&self) -> StoreResult<CascadeSettings> {
        self.with_conn(|c| read_settings(&c.transaction()?))
    }

    /// Merges `patch` into the stored settings, validates the result and returns it.
    pub fn update_cascade_settings(
        &self,
        patch: &CascadeSettingsPatch,
    ) -> StoreResult<CascadeSettings> {
        self.with_conn(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut s = read_settings(&tx)?;
            if let Some(v) = patch.enabled {
                s.enabled = v;
            }
            if let Some(v) = patch.threshold {
                s.threshold = v;
            }
            if let Some(v) = patch.escalation {
                s.escalation = v;
            }
            if let Some(v) = patch.allow_cloud {
                s.allow_cloud = v;
            }
            if let Some(v) = &patch.oracle_engine {
                s.oracle_engine = v.clone();
            }
            if let Some(v) = patch.oracle_budget_usd {
                s.oracle_budget_usd = v;
            }
            if let Some(v) = patch.max_packet_bytes {
                s.max_packet_bytes = v;
            }
            if let Some(v) = patch.max_oracle_calls_per_turn {
                s.max_oracle_calls_per_turn = v;
            }
            if let Some(v) = patch.oracle_timeout_s {
                s.oracle_timeout_s = v;
            }
            validate(&s)?;
            let pairs = [
                ("enabled", s.enabled.to_string()),
                ("threshold", s.threshold.to_string()),
                (
                    "escalation",
                    if s.escalation == Escalation::Auto {
                        "auto"
                    } else {
                        "manual"
                    }
                    .to_string(),
                ),
                ("allow_cloud", s.allow_cloud.to_string()),
                ("oracle_engine", s.oracle_engine.clone().unwrap_or_default()),
                ("oracle_budget_usd", s.oracle_budget_usd.to_string()),
                ("max_packet_bytes", s.max_packet_bytes.to_string()),
                (
                    "max_oracle_calls_per_turn",
                    s.max_oracle_calls_per_turn.to_string(),
                ),
                ("oracle_timeout_s", s.oracle_timeout_s.to_string()),
            ];
            for (k, v) in pairs {
                tx.execute(
                    "INSERT INTO settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![format!("cascade.{k}"), v],
                )?;
            }
            tx.commit()?;
            Ok(s)
        })
    }

    /// Adopts a gate; a re-adoption clears the stored baseline (it must be run again).
    pub fn put_gate(
        &self,
        project_id: &str,
        cfg: &GateConfig,
        source: &str,
        file_sha256: Option<&str>,
        now: i64,
    ) -> StoreResult<()> {
        let json = serde_json::to_string(cfg)?;
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO project_gates (project_id, config_json, source, file_sha256, adopted_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(project_id) DO UPDATE SET config_json = excluded.config_json,
                   source = excluded.source, file_sha256 = excluded.file_sha256,
                   adopted_at = excluded.adopted_at, baseline = NULL, baseline_failed_step = NULL",
                params![project_id, json, source, file_sha256, now],
            )?;
            Ok(())
        })
    }

    pub fn get_gate(&self, project_id: &str) -> StoreResult<Option<ProjectGate>> {
        self.with_conn(|c| {
            let row = c
                .query_row(
                    "SELECT config_json, source, file_sha256, adopted_at, baseline, baseline_failed_step
                     FROM project_gates WHERE project_id = ?1",
                    params![project_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()?;
            row.map(|(json, source, file_sha256, adopted_at, baseline, baseline_failed_step)| {
                Ok(ProjectGate {
                    project_id: project_id.to_string(),
                    config: serde_json::from_str(&json)?,
                    source,
                    file_sha256,
                    adopted_at,
                    baseline,
                    baseline_failed_step,
                })
            })
            .transpose()
        })
    }

    /// Stores the baseline result (`passed`, `failed` or `error`) of the adopted gate.
    pub fn set_gate_baseline(
        &self,
        project_id: &str,
        baseline: &str,
        failed_step: Option<&str>,
    ) -> StoreResult<()> {
        self.with_conn(|c| {
            let n = c.execute(
                "UPDATE project_gates SET baseline = ?2, baseline_failed_step = ?3 WHERE project_id = ?1",
                params![project_id, baseline, failed_step],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("gate of project {project_id}")));
            }
            Ok(())
        })
    }

    pub fn delete_gate(&self, project_id: &str) -> StoreResult<bool> {
        self.with_conn(|c| {
            Ok(c.execute(
                "DELETE FROM project_gates WHERE project_id = ?1",
                params![project_id],
            )? > 0)
        })
    }

    /// Inserts a `running` run. A second running run for the session is a [`StoreError::Conflict`].
    pub fn insert_run(&self, r: &NewRun<'_>) -> StoreResult<()> {
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO cascade_runs (id, session_id, project_id, engine_id, task_type, state, threshold, base_sha, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6, ?7, ?8)",
                params![r.id, r.session_id, r.project_id, r.engine_id, r.task_type, r.threshold, r.base_sha, r.started_at],
            )
            .map(|_| ())
            .map_err(|e| match e {
                rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
                    StoreError::Conflict("cascade running".into())
                }
                e => e.into(),
            })
        })
    }

    pub fn update_run(&self, id: &str, p: &RunPatch<'_>) -> StoreResult<()> {
        self.with_conn(|c| {
            let n = c.execute(
                "UPDATE cascade_runs SET state = COALESCE(?2, state), verdict = COALESCE(?3, verdict),
                   reason = COALESCE(?4, reason), gate_failures = COALESCE(?5, gate_failures),
                   oracle_engine = COALESCE(?6, oracle_engine), child_session_id = COALESCE(?7, child_session_id),
                   packet_json = COALESCE(?8, packet_json), packet_sha256 = COALESCE(?9, packet_sha256),
                   packet_bytes = COALESCE(?10, packet_bytes), finished_at = COALESCE(?11, finished_at)
                 WHERE id = ?1",
                params![
                    id,
                    p.state.map(CascadeState::as_str),
                    p.verdict.map(Verdict::as_str),
                    p.reason,
                    p.gate_failures,
                    p.oracle_engine,
                    p.child_session_id,
                    p.packet.map(|x| x.0),
                    p.packet.map(|x| x.1),
                    p.packet.map(|x| x.2 as i64),
                    p.finished_at
                ],
            )?;
            if n == 0 {
                return Err(StoreError::NotFound(format!("cascade run {id}")));
            }
            Ok(())
        })
    }

    /// The run with its gate runs. `with_packet` fills the stored packet body.
    pub fn get_run(&self, id: &str, with_packet: bool) -> StoreResult<CascadeRunView> {
        let mut v = self.with_conn(|c| {
            let raw = c
                .query_row(
                    &format!("SELECT {RUN_COLS} FROM cascade_runs WHERE id = ?1"),
                    params![id],
                    run_from_row,
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound(format!("cascade run {id}")))?;
            let mut v = finish_run(raw)?;
            if with_packet {
                v.packet = c.query_row(
                    "SELECT packet_json FROM cascade_runs WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )?;
            }
            Ok(v)
        })?;
        v.gate_runs = self.list_gate_runs(id)?;
        Ok(v)
    }

    /// Newest first, optionally for one session.
    pub fn list_cascade_runs(
        &self,
        session_id: Option<&str>,
        limit: u32,
    ) -> StoreResult<Vec<CascadeRunView>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {RUN_COLS} FROM cascade_runs WHERE (?1 IS NULL OR session_id = ?1)
                 ORDER BY started_at DESC, rowid DESC LIMIT ?2"
            ))?;
            let rows = stmt
                .query_map(params![session_id, limit], run_from_row)?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter().map(finish_run).collect()
        })
    }

    pub fn insert_gate_run(&self, g: &NewGateRun<'_>) -> StoreResult<i64> {
        let steps = serde_json::to_string(g.steps)?;
        let trace = g.trace.map(serde_json::to_string).transpose()?;
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO cascade_gate_runs (run_id, seq, session_id, result, failed_step, exit_code, timed_out,
                   duration_ms, steps_json, trace_json, stats_row_id, gate_inputs_changed, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    g.run_id, g.seq, g.session_id, g.result.as_str(), g.failed_step, g.exit_code, g.timed_out,
                    g.duration_ms as i64, steps, trace, g.stats_row_id, g.gate_inputs_changed, g.started_at
                ],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    pub fn list_gate_runs(&self, run_id: &str) -> StoreResult<Vec<CascadeGateRun>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT id, run_id, seq, session_id, result, failed_step, exit_code, timed_out, duration_ms,
                        steps_json, trace_json, stats_row_id, gate_inputs_changed, started_at
                 FROM cascade_gate_runs WHERE run_id = ?1 ORDER BY seq, id",
            )?;
            let rows = stmt
                .query_map(params![run_id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?, r.get(5)?, r.get(6)?, r.get::<_, bool>(7)?, r.get::<_, i64>(8)?,
                        r.get::<_, String>(9)?, r.get::<_, Option<String>>(10)?, r.get(11)?, r.get::<_, bool>(12)?,
                        r.get(13)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|t| {
                    Ok(CascadeGateRun {
                        id: t.0,
                        run_id: t.1,
                        seq: t.2 as u32,
                        session_id: t.3,
                        result: serde_json::from_value(serde_json::Value::String(t.4.clone()))
                            .map_err(|_| StoreError::InvalidEnum(t.4))?,
                        failed_step: t.5,
                        exit_code: t.6,
                        timed_out: t.7,
                        duration_ms: t.8.max(0) as u64,
                        steps: serde_json::from_str(&t.9)?,
                        trace: t.10.map(|s| serde_json::from_str(&s)).transpose()?,
                        stats_row_id: t.11,
                        gate_inputs_changed: t.12,
                        started_at: t.13,
                    })
                })
                .collect()
        })
    }

    pub fn insert_oracle_call(&self, o: &NewOracleCall<'_>) -> StoreResult<i64> {
        let withheld = serde_json::to_string(o.withheld_files)?;
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO cascade_oracle_calls (kind, run_id, session_id, child_session_id, withheld_files,
                   oracle_engine, vendor, locality, consent, packet_sha256, packet_bytes, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    o.kind, o.run_id, o.session_id, o.child_session_id, withheld, o.oracle_engine, o.vendor,
                    o.locality, o.consent, o.packet_sha256, o.packet_bytes as i64, o.created_at
                ],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    /// Newest first. `run_id` narrows to one run.
    pub fn list_oracle_calls(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> StoreResult<Vec<OracleCall>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT id, kind, run_id, session_id, child_session_id, withheld_files, oracle_engine, vendor,
                        locality, consent, packet_sha256, packet_bytes, created_at
                 FROM cascade_oracle_calls WHERE (?1 IS NULL OR run_id = ?1) ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![run_id, limit], |r| {
                    Ok((
                        OracleCall {
                            id: r.get(0)?,
                            kind: r.get(1)?,
                            run_id: r.get(2)?,
                            session_id: r.get(3)?,
                            child_session_id: r.get(4)?,
                            withheld_files: Vec::new(),
                            oracle_engine: r.get(6)?,
                            vendor: r.get(7)?,
                            locality: r.get(8)?,
                            consent: r.get(9)?,
                            packet_sha256: r.get(10)?,
                            packet_bytes: r.get::<_, i64>(11)?.max(0) as u64,
                            created_at: r.get(12)?,
                        },
                        r.get::<_, String>(5)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(mut o, w)| {
                    o.withheld_files = serde_json::from_str(&w)?;
                    Ok(o)
                })
                .collect()
        })
    }

    /// Startup sweep: runs still `running` end `aborted` with reason `daemon_restart`.
    pub fn abort_running_cascades(&self, now: i64) -> StoreResult<usize> {
        self.with_conn(|c| {
            Ok(c.execute(
                "UPDATE cascade_runs SET state = 'finished', verdict = 'aborted', reason = 'daemon_restart',
                   finished_at = ?1 WHERE state = 'running'",
                params![now],
            )?)
        })
    }

    /// A user turn abandons a waiting escalation: `awaiting_escalation` runs become `superseded`.
    pub fn supersede_awaiting(&self, session_id: &str, now: i64) -> StoreResult<usize> {
        self.with_conn(|c| {
            Ok(c.execute(
                "UPDATE cascade_runs SET state = 'finished', verdict = 'superseded', finished_at = ?2
                 WHERE session_id = ?1 AND state = 'awaiting_escalation'",
                params![session_id, now],
            )?)
        })
    }

    pub fn has_running_cascade(&self, session_id: &str) -> StoreResult<bool> {
        self.with_conn(|c| {
            Ok(c.query_row(
                "SELECT EXISTS(SELECT 1 FROM cascade_runs WHERE session_id = ?1 AND state = 'running')",
                params![session_id],
                |r| r.get(0),
            )?)
        })
    }

    /// True for a session created by an escalation or an `ask_oracle` consultation.
    pub fn is_oracle_child(&self, session_id: &str) -> StoreResult<bool> {
        self.with_conn(|c| {
            Ok(c.query_row(
                "SELECT EXISTS(SELECT 1 FROM cascade_oracle_calls WHERE child_session_id = ?1)",
                params![session_id],
                |r| r.get(0),
            )?)
        })
    }
}
