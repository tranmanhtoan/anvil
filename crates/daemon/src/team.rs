//! Team roster, engine health and failover: bookkeeping after each turn.

use anvil_adapters::{QuotaWindow, classify::compile_quota_patterns, classify::quota_reset_at};
use anvil_broker::team::{HealthPolicy, effective, mark_down_until, on_failure, on_success, reset};
use anvil_protocol::{
    AdapterManifest, EngineView, FailoverRecord, FailureClass, HealthStatus, HealthView,
    PutRosterRequest, RosterEntry, Session, TaskType, TeamRole, TeamSettings, TeamSettingsPatch,
};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use regex::Regex;
use serde::Deserialize;

use crate::turn::unix_now;
use crate::{ApiError, AppState};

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

const WEEK_S: i64 = 7 * 86_400;

fn engine_view(
    state: &AppState,
    manifest: &AdapterManifest,
    now: i64,
) -> Result<EngineView, ApiError> {
    let roster = state
        .store
        .list_roster()?
        .into_iter()
        .find(|r| r.engine_id == manifest.id);
    let health = state.store.get_health(&manifest.id)?;
    Ok(EngineView {
        engine_id: manifest.id.clone(),
        display_name: manifest.display_name.clone(),
        vendor: manifest.vendor().to_string(),
        installed: state.installed_cache.is_installed(&manifest.id),
        role: roster.as_ref().map(|r| r.role),
        enabled: roster.as_ref().is_none_or(|r| r.enabled),
        priority: roster.as_ref().map_or(100, |r| r.priority),
        health: HealthView {
            status: effective(&health, now),
            consecutive_failures: health.consecutive_failures,
            cooldown_until: health.cooldown_until,
            last_error_class: health.last_error_class.map(|c| c.as_str().to_string()),
        },
        stats7d: state.store.engine_stats(&manifest.id, now - WEEK_S)?,
    })
}

fn known_engine(state: &AppState, engine: &str) -> Result<AdapterManifest, ApiError> {
    state
        .adapters
        .get(engine)
        .cloned()
        .ok_or_else(|| ApiError::NotFound(format!("unknown engine '{engine}'")))
}

pub(crate) async fn list_engines(
    State(state): State<AppState>,
) -> Result<Json<Vec<EngineView>>, ApiError> {
    let now = unix_now();
    let mut views = Vec::new();
    for manifest in state.adapters.list() {
        views.push(engine_view(&state, &manifest, now)?);
    }
    views.sort_by(|a, b| a.engine_id.cmp(&b.engine_id));
    Ok(Json(views))
}

pub(crate) async fn put_roster(
    State(state): State<AppState>,
    AxumPath(engine): AxumPath<String>,
    Json(req): Json<PutRosterRequest>,
) -> Result<Json<RosterEntry>, ApiError> {
    known_engine(&state, &engine)?;
    let role = TeamRole::parse(&req.role).ok_or_else(|| {
        ApiError::BadRequest(format!(
            "unknown role '{}'; use lead, deputy, multimodal or member",
            req.role
        ))
    })?;
    let entry = state
        .store
        .put_roster(&engine, role, req.enabled, req.priority, unix_now())?;
    Ok(Json(entry))
}

pub(crate) async fn delete_roster(
    State(state): State<AppState>,
    AxumPath(engine): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    state.store.remove_roster(&engine)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn reset_health(
    State(state): State<AppState>,
    AxumPath(engine): AxumPath<String>,
) -> Result<Json<EngineView>, ApiError> {
    let manifest = known_engine(&state, &engine)?;
    let now = unix_now();
    state.store.update_health(&engine, now, |_| reset())?;
    Ok(Json(engine_view(&state, &manifest, now)?))
}

#[derive(Deserialize)]
pub(crate) struct FailoversQuery {
    limit: Option<u32>,
}

pub(crate) async fn list_failovers(
    State(state): State<AppState>,
    Query(q): Query<FailoversQuery>,
) -> Result<Json<Vec<FailoverRecord>>, ApiError> {
    let limit = q.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(ApiError::BadRequest(
            "limit must be between 1 and 200".into(),
        ));
    }
    Ok(Json(state.store.list_failovers(limit)?))
}

pub(crate) async fn get_settings(
    State(state): State<AppState>,
) -> Result<Json<TeamSettings>, ApiError> {
    Ok(Json(state.store.team_settings()?))
}

/// A merge: absent keys keep their stored value, unknown keys are a 400, the reply is the full
/// merged object.
pub(crate) async fn put_settings(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<TeamSettings>, ApiError> {
    let patch: TeamSettingsPatch = serde_json::from_slice(&body)
        .map_err(|e| ApiError::BadRequest(format!("invalid settings: {e}")))?;
    Ok(Json(state.store.update_team_settings(&patch)?))
}

#[cfg(test)]
mod route_tests;
#[cfg(test)]
mod tests;
