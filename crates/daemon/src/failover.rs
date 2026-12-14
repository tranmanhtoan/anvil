//! Quota-aware failover: when a turn fails because its engine is out of quota (or down), fork the
//! session onto a deputy from a different vendor and run the same prompt there once.

use anvil_adapters::classify_task;
use anvil_broker::team::{Candidate, FailoverSettings, Tried, pick_failover};
use anvil_protocol::{
    AgUiFrame, EventKind, FailoverAttempt, FailoverInfo, FailoverMode, FailureClass, HealthStatus,
    SendTurnResponse, Session, TransportKind,
    preamble::{handoff_preamble, strip_handoff_preamble},
};
use chrono::Utc;
use serde_json::json;

use crate::turn::{Hop, execute_turn, unix_now};
use crate::{AppState, fork};

/// What `try_failover` decided.
pub(crate) enum FailoverOutcome {
    /// No failover happened; the caller returns the original error.
    Skipped,
    /// A failover was tried and did not complete; the caller returns the original error plus this.
    Failed(FailoverAttempt),
    /// The prompt ran on the deputy.
    Done(Box<SendTurnResponse>),
}

fn is_local(state: &AppState, engine_id: &str) -> bool {
    state
        .adapters
        .get(engine_id)
        .is_some_and(|m| m.transport == TransportKind::BuiltinLocal)
}

fn vendor_of(state: &AppState, engine_id: &str) -> String {
    state
        .adapters
        .get(engine_id)
        .map_or_else(|| engine_id.to_string(), |m| m.vendor().to_string())
}

/// Roster engines that exist, can run, and are described for `pick_failover`.
fn candidates(state: &AppState) -> Vec<Candidate> {
    let roster = state.store.list_roster().unwrap_or_default();
    roster
        .into_iter()
        .filter_map(|entry| {
            let manifest = state.adapters.get(&entry.engine_id)?;
            state.resolve_adapter(&entry.engine_id).ok()?;
            let health = state.store.get_health(&entry.engine_id).ok()?;
            Some(Candidate {
                engine_id: entry.engine_id.clone(),
                vendor: manifest.vendor().to_string(),
                role: entry.role,
                enabled: entry.enabled,
                priority: entry.priority,
                installed: state.installed_cache.is_installed(&entry.engine_id),
                is_local: manifest.transport == TransportKind::BuiltinLocal,
                health,
            })
        })
        .collect()
}

fn note_no_deputy(state: &AppState, session: &Session, class: FailureClass) {
    let event = state.store.append_event(
        &session.id,
        EventKind::Error,
        json!({
            "message": "no eligible failover engine",
            "reason": class.as_str(),
            "needs_attention": true,
            "ts": Utc::now(),
        }),
        None,
    );
    if let Ok(event) = event {
        state.emit(AgUiFrame::SessionEvent { event });
    }
}

/// Decides whether to fail over after a failed turn and, when so, runs the prompt on the deputy.
/// `health` is the engine's effective status after this failure was recorded.
pub(crate) async fn try_failover(
    state: &AppState,
    session: &Session,
    prompt: &str,
    hop: &Hop,
    class: FailureClass,
    health: Option<HealthStatus>,
) -> FailoverOutcome {
    if class == FailureClass::UserError {
        return FailoverOutcome::Skipped;
    }
    let triggered = matches!(
        class,
        FailureClass::Quota | FailureClass::RateLimited | FailureClass::AuthRequired
    ) || health == Some(HealthStatus::Down);
    let Ok(settings) = state.store.team_settings() else {
        return FailoverOutcome::Skipped;
    };
    if !triggered || settings.failover_mode != FailoverMode::Auto || hop.depth >= settings.max_depth
    {
        return FailoverOutcome::Skipped;
    }
    // Spent so far is read fresh: the parent may have spent budget on earlier turns.
    let Ok(fresh) = state.store.get_session(&session.id) else {
        return FailoverOutcome::Skipped;
    };
    let child_budget = match fresh.budget_limit_usd {
        Some(limit) => {
            let remaining = limit - fresh.spent_usd;
            if remaining <= 0.0 {
                tracing::info!(session = %session.id, "failover skipped: no budget left");
                return FailoverOutcome::Skipped;
            }
            Some(remaining)
        }
        None => None,
    };

    let from_engine = session.engine_id.clone();
    let from_vendor = vendor_of(state, &from_engine);
    let original = strip_handoff_preamble(prompt).to_string();
    let now = unix_now();
    let mut tried = Tried {
        engines: hop.tried_engines.clone(),
        vendors: hop.tried_vendors.clone(),
        failing_is_local: is_local(state, &from_engine),
    };
    tried.engines.push(from_engine.clone());
    tried.vendors.push(from_vendor.clone());
    let task = classify_task(&original, hop.has_image);
    let pick_settings = FailoverSettings {
        allow_local_to_cloud: settings.allow_local_to_cloud,
    };
    let Some(to_engine) = pick_failover(&candidates(state), &tried, task, &pick_settings, now)
    else {
        note_no_deputy(state, session, class);
        return FailoverOutcome::Skipped;
    };

    let attempt = |error: String| {
        FailoverOutcome::Failed(FailoverAttempt {
            to_engine: to_engine.clone(),
            error,
        })
    };
    let forked = match fork::fork_core(
        state,
        &fresh,
        &to_engine,
        None,
        original.clone(),
        vec![format!(
            "engine {from_engine} unavailable: {}",
            class.as_str()
        )],
        child_budget,
    ) {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(session = %session.id, error = e.message(), "failover fork failed");
            return attempt(e.message().to_string());
        }
    };
    let child = forked.session;
    if let Err(e) = state.store.insert_failover(
        &session.id,
        &child.id,
        &from_engine,
        &to_engine,
        class.as_str(),
        now,
    ) {
        tracing::warn!(error = %e, "could not record the failover");
    }
    let info = FailoverInfo {
        from_engine: from_engine.clone(),
        to_engine: to_engine.clone(),
        reason: class.as_str().to_string(),
        from_session_id: session.id.clone(),
        to_session_id: child.id.clone(),
    };
    if let Ok(event) = state.store.append_event(
        &session.id,
        EventKind::Failover,
        serde_json::to_value(&info).unwrap_or_default(),
        None,
    ) {
        state.emit(AgUiFrame::SessionEvent { event });
    }
    state.emit(AgUiFrame::SessionStatusChanged {
        session_id: child.id.clone(),
        status: child.status,
    });

    let nested_hop = Hop {
        depth: hop.depth + 1,
        origin_session_id: hop.origin_session_id.clone(),
        tried_engines: tried.engines.clone(),
        tried_vendors: tried.vendors.clone(),
        has_image: hop.has_image,
        new_wave: false,
    };
    let nested_prompt = format!(
        "{}{original}",
        handoff_preamble(&from_engine, class.as_str())
    );
    match Box::pin(execute_turn(state, child, nested_prompt, nested_hop)).await {
        Ok(mut response) => {
            // A deeper hop reports its own final engine; the outer info keeps the first reason.
            let final_info = match response.failover.take() {
                Some(inner) => FailoverInfo {
                    to_engine: inner.to_engine,
                    to_session_id: inner.to_session_id,
                    ..info
                },
                None => info,
            };
            response.failover = Some(final_info);
            FailoverOutcome::Done(Box::new(response))
        }
        Err(e) => attempt(e.api.message().to_string()),
    }
}

#[cfg(test)]
mod tests;
