//! One agent turn: shared by `POST /v1/sessions/{id}/turn` and, later, by failover re-runs.

use std::path::PathBuf;

use anvil_adapters::classify::classify;
use anvil_adapters::{QuotaWindow, TurnInput, classify_task};
use anvil_protocol::{
    AgUiFrame, EventKind, FailoverAttempt, FailureClass, SendTurnResponse, Session, SessionStatus,
    preamble::strip_handoff_preamble,
};
use axum::Json;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde_json::json;

use crate::failover::{self, FailoverOutcome};
use crate::{ApiError, AppState, team};

/// Where a turn sits in a failover chain. A user turn starts at depth 0 with nothing tried.
#[derive(Debug, Clone, Default)]
pub(crate) struct Hop {
    pub depth: u8,
    pub origin_session_id: String,
    pub tried_engines: Vec<String>,
    pub tried_vendors: Vec<String>,
    /// The request said the task includes an image (labels statistics only).
    pub has_image: bool,
    /// The request starts a new Task Wave (a model upgrade may take effect).
    pub new_wave: bool,
}

/// A failed turn: the original API error, plus the failover that was tried and did not complete.
#[derive(Debug)]
pub(crate) struct TurnError {
    pub api: ApiError,
    pub failover_attempt: Option<FailoverAttempt>,
}

impl From<ApiError> for TurnError {
    fn from(api: ApiError) -> Self {
        Self {
            api,
            failover_attempt: None,
        }
    }
}

impl IntoResponse for TurnError {
    fn into_response(self) -> Response {
        let Some(attempt) = self.failover_attempt else {
            return self.api.into_response();
        };
        let message = self.api.message().to_string();
        let status = self.api.status();
        (
            status,
            Json(json!({ "error": message, "failover_attempt": attempt })),
        )
            .into_response()
    }
}

/// What a finished turn hands back to `execute_turn` besides the response.
struct RunOk {
    response: SendTurnResponse,
    cost_usd: f64,
    quota: Vec<QuotaWindow>,
}

/// A failed turn. `class` is set only when the engine itself failed (not for budget, rate-limit
/// or bookkeeping errors), so only those turns count towards statistics and health.
struct RunFailure {
    api: ApiError,
    class: Option<FailureClass>,
}

impl<E: Into<ApiError>> From<E> for RunFailure {
    fn from(e: E) -> Self {
        Self {
            api: e.into(),
            class: None,
        }
    }
}

pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub(crate) async fn execute_turn(
    state: &AppState,
    session: Session,
    prompt: String,
    hop: Hop,
) -> Result<SendTurnResponse, TurnError> {
    let task_type = classify_task(strip_handoff_preamble(&prompt), hop.has_image);
    let started = std::time::Instant::now();
    let original_prompt = prompt.clone();
    let result = run_turn_once(state, &session, prompt, hop.new_wave).await;
    let latency_ms = started.elapsed().as_millis() as i64;
    match result {
        Ok(ok) => {
            team::record_outcome(
                state,
                &session,
                task_type,
                team::Outcome::Done {
                    cost_usd: ok.cost_usd,
                    quota: &ok.quota,
                },
                latency_ms,
                unix_now(),
            );
            Ok(ok.response)
        }
        Err(fail) => {
            let mut health = None;
            if let Some(class) = fail.class {
                health = team::record_outcome(
                    state,
                    &session,
                    task_type,
                    team::Outcome::Failed { class },
                    latency_ms,
                    unix_now(),
                );
            }
            let mut failover_attempt = None;
            if let Some(class) = fail.class {
                match failover::try_failover(state, &session, &original_prompt, &hop, class, health)
                    .await
                {
                    FailoverOutcome::Done(response) => return Ok(*response),
                    FailoverOutcome::Failed(attempt) => failover_attempt = Some(attempt),
                    FailoverOutcome::Skipped => {}
                }
            }
            Err(TurnError {
                api: fail.api,
                failover_attempt,
            })
        }
    }
}

async fn run_turn_once(
    state: &AppState,
    session: &Session,
    prompt: String,
    new_wave: bool,
) -> Result<RunOk, RunFailure> {
    if session.status == SessionStatus::Done {
        return Err(ApiError::Conflict(
            "session was applied and its worktree removed; start a new session".into(),
        )
        .into());
    }
    state.broker.check_turn(&session.id).map_err(|retry| {
        ApiError::TooManyRequests(format!(
            "too many turns in a short time for this session; wait {}s and send again",
            retry.as_secs() + 1
        ))
    })?;
    if let Some(limit) = session.budget_limit_usd {
        if session.spent_usd >= limit {
            return Err(ApiError::BudgetExceeded(format!(
                "this session reached its spending limit (${:.4} spent, limit ${:.4}). Raise the budget or start a new session",
                session.spent_usd, limit
            ))
            .into());
        }
    }

    let new_wave = new_wave || crate::device::is_first_turn(state, &session.id)?;
    let (adapter, picked) = state.resolve_adapter_for(session, new_wave).await?;
    let shadow = state
        .worktrees
        .open_shadow(&session.worktree_id, PathBuf::from(&session.worktree_path))?;

    state
        .store
        .update_session_status(&session.id, SessionStatus::Running)?;
    state.emit(AgUiFrame::SessionStatusChanged {
        session_id: session.id.clone(),
        status: SessionStatus::Running,
    });

    let mut emitted = Vec::new();
    let pre_sha = shadow.snapshot("pre-turn")?;
    let start_ev = state.store.append_event(
        &session.id,
        EventKind::TurnStart,
        json!({ "prompt": prompt }),
        Some(&pre_sha),
    )?;
    state.emit(AgUiFrame::SessionEvent {
        event: start_ev.clone(),
    });
    emitted.push(start_ev);
    if let Some(ev) = crate::device::note_model_switch(state, session, picked.as_ref())? {
        emitted.push(ev);
    }

    let mcp_turn = state.mcp.open_turn(
        &session.id,
        session.autonomy_tier,
        PathBuf::from(&session.worktree_path),
    );
    let turn_res = adapter
        .run_turn(TurnInput {
            session_id: session.id.clone(),
            worktree_path: PathBuf::from(&session.worktree_path),
            prompt,
            autonomy_tier: session.autonomy_tier,
            mcp_url: mcp_turn.as_ref().map(|t| t.url.clone()),
            mcp_servers: mcp_turn
                .as_ref()
                .map(|t| t.servers.clone())
                .unwrap_or_default(),
        })
        .await;
    drop(mcp_turn);

    match turn_res {
        Ok(output) => {
            for ev in output.events {
                let stored = state
                    .store
                    .append_event(&session.id, ev.kind, ev.payload, None)?;
                state.emit(AgUiFrame::SessionEvent {
                    event: stored.clone(),
                });
                emitted.push(stored);
            }
            let post_sha = shadow.snapshot("post-turn")?;
            let changed = shadow.changed_files(&pre_sha, Some(&post_sha))?;
            if output.cost_usd > 0.0 {
                let _ = state
                    .store
                    .add_session_spend(&session.id, output.cost_usd)?;
            }
            let done_ev = state.store.append_event(
                &session.id,
                EventKind::TurnComplete,
                json!({
                    "changed_files": changed,
                    "cost_usd": output.cost_usd,
                    "quota": output.quota,
                    "usage": {
                        "input_tokens": output.usage.input_tokens,
                        "output_tokens": output.usage.output_tokens,
                        "cached_tokens": output.usage.cached_tokens,
                        "context_tokens": output.usage.context_tokens,
                        "context_window": output.usage.context_window,
                    },
                }),
                Some(&post_sha),
            )?;
            state.emit(AgUiFrame::SessionEvent {
                event: done_ev.clone(),
            });
            emitted.push(done_ev);
            state
                .store
                .update_session_status(&session.id, SessionStatus::Idle)?;
            state.emit(AgUiFrame::SessionStatusChanged {
                session_id: session.id.clone(),
                status: SessionStatus::Idle,
            });
            let updated = state.store.get_session(&session.id)?;
            Ok(RunOk {
                response: SendTurnResponse {
                    session: updated,
                    events: emitted,
                    shadow_sha: Some(post_sha),
                    failover: None,
                    cascade: None,
                },
                cost_usd: output.cost_usd,
                quota: output.quota,
            })
        }
        Err(err) => {
            let class = classify(&err, &team::quota_patterns(state, &session.engine_id));
            let err_ev = state.store.append_event(
                &session.id,
                EventKind::Error,
                json!({ "message": err.to_string(), "ts": Utc::now() }),
                None,
            )?;
            state.emit(AgUiFrame::SessionEvent { event: err_ev });
            state
                .store
                .update_session_status(&session.id, SessionStatus::Failed)?;
            state.emit(AgUiFrame::SessionStatusChanged {
                session_id: session.id.clone(),
                status: SessionStatus::Failed,
            });
            Err(RunFailure {
                api: ApiError::from(err),
                class: Some(class),
            })
        }
    }
}
