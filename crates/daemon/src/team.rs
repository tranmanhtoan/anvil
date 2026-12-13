//! Team roster, engine health and failover: bookkeeping after each turn.

use anvil_adapters::{QuotaWindow, classify::compile_quota_patterns, classify::quota_reset_at};
use anvil_broker::team::{HealthPolicy, effective, mark_down_until, on_failure, on_success};
use anvil_protocol::{FailureClass, HealthStatus, Session, TaskType};
use regex::Regex;

use crate::AppState;

/// How a turn ended, as far as statistics and health are concerned.
pub(crate) enum Outcome<'a> {
    Done {
        cost_usd: f64,
        quota: &'a [QuotaWindow],
    },
    Failed {
        class: FailureClass,
    },
}

/// The engine's extra `[team] quota_patterns`, compiled. Invalid patterns are skipped.
pub(crate) fn quota_patterns(state: &AppState, engine_id: &str) -> Vec<Regex> {
    let Some(manifest) = state.adapters.get(engine_id) else {
        return Vec::new();
    };
    let Some(team) = manifest.team.as_ref() else {
        return Vec::new();
    };
    let compiled = compile_quota_patterns(&team.quota_patterns);
    if compiled.len() != team.quota_patterns.len() {
        tracing::warn!(
            engine = engine_id,
            "ignored invalid quota_patterns regex in manifest"
        );
    }
    compiled
}

/// Records one finished turn: a statistics row and a health transition. `UserError` turns are
/// skipped. Storage failures are logged and never change the turn's result. Returns the engine's
/// effective status afterwards (`None` when nothing was recorded or the store failed).
pub(crate) fn record_outcome(
    state: &AppState,
    session: &Session,
    task_type: TaskType,
    outcome: Outcome<'_>,
    latency_ms: i64,
    now: i64,
) -> Option<HealthStatus> {
    let engine = session.engine_id.as_str();
    let (done, cost, class) = match &outcome {
        Outcome::Done { cost_usd, .. } => (true, *cost_usd, None),
        Outcome::Failed { class } => (false, 0.0, Some(*class)),
    };
    if class == Some(FailureClass::UserError) {
        return None;
    }
    if let Err(e) = state.store.insert_stat(
        engine,
        Some(&session.id),
        task_type,
        done,
        latency_ms,
        cost,
        now,
    ) {
        tracing::warn!(engine, error = %e, "could not record engine statistics");
    }
    let policy = state
        .store
        .team_settings()
        .map(|s| HealthPolicy {
            fail_threshold: s.fail_threshold,
            ..HealthPolicy::default()
        })
        .unwrap_or_default();
    let mut before = HealthStatus::Healthy;
    let updated = state.store.update_health(engine, now, |h| {
        before = effective(&h, now);
        match &outcome {
            Outcome::Done { quota, .. } => {
                let ok = on_success(&h, now);
                match quota_reset_at(quota) {
                    Some(reset) => mark_down_until(&ok, reset, now),
                    None => ok,
                }
            }
            Outcome::Failed { class } => on_failure(&h, *class, now, None, &policy),
        }
    });
    match updated {
        Ok(h) => {
            let after = effective(&h, now);
            if after != before {
                tracing::info!(
                    engine,
                    from = before.as_str(),
                    to = after.as_str(),
                    class = h.last_error_class.map_or("none", |c| c.as_str()),
                    "engine health changed"
                );
            }
            Some(after)
        }
        Err(e) => {
            tracing::warn!(engine, error = %e, "could not update engine health");
            None
        }
    }
}

#[cfg(test)]
mod tests;
