//! Capability router glue: gathers local history, ranks engines, serves `POST /v1/route/suggest`
//! and resolves `engine_id: "auto"`. The scoring itself is pure and lives in `anvil-adapters`.
use anvil_adapters::router::{RouteInput, rank};
use anvil_adapters::task_type::classify_task;
use anvil_protocol::{RankedEngine, RouteSuggestRequest, RouteSuggestResponse, TaskType};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;

use crate::turn::unix_now;
use crate::{ApiError, AppState};

pub(crate) const MAX_PROMPT: usize = 20_000;
const WINDOW_S: i64 = 30 * 86_400;
/// Setting `router.roster_only`; anything but "false" (or no row) means roster engines only.
const ROSTER_ONLY_KEY: &str = "router.roster_only";

/// Classifies `prompt` (absent means task type `other`) and ranks the eligible engines.
pub(crate) fn suggest(
    state: &AppState,
    prompt: Option<&str>,
    has_image: bool,
) -> Result<(TaskType, Vec<RankedEngine>), ApiError> {
    let now = unix_now();
    let task = classify_task(prompt.unwrap_or(""), has_image);
    let roster = state.store.list_roster()?;
    let summary = state.store.engine_task_summary(now - WINDOW_S)?;
    let mut inputs = Vec::new();
    for m in state.adapters.list() {
        let entry = roster.iter().find(|r| r.engine_id == m.id);
        let s = summary
            .iter()
            .find(|s| s.engine_id == m.id && s.task_type == task.as_str());
        inputs.push(RouteInput {
            installed: state.installed_cache.is_installed(&m.id),
            health: state.store.get_health(&m.id)?,
            role: entry.map(|r| r.role),
            enabled: entry.is_none_or(|r| r.enabled),
            multimodal: m.capabilities.multimodal,
            done: s.map_or(0, |s| s.done),
            failed: s.map_or(0, |s| s.failed),
            mean_latency_ms: s.map_or(0.0, |s| s.mean_latency_ms),
            mean_cost_usd: s.map_or(0.0, |s| s.mean_cost_usd),
            engine_id: m.id,
        });
    }
    let roster_only = state.store.get_setting(ROSTER_ONLY_KEY)?.as_deref() != Some("false");
    Ok((task, rank(task, &inputs, roster_only, now)))
}

fn check_prompt(prompt: &str) -> Result<(), ApiError> {
    if prompt.chars().count() > MAX_PROMPT {
        return Err(ApiError::BadRequest(format!(
            "prompt must be at most {MAX_PROMPT} characters"
        )));
    }
    Ok(())
}

/// Resolves `engine_id: "auto"` to the top-ranked engine id (409 when nothing is eligible).
pub(crate) fn resolve_auto(
    state: &AppState,
    prompt: Option<&str>,
    has_image: bool,
) -> Result<String, ApiError> {
    if let Some(p) = prompt {
        check_prompt(p)?;
    }
    let (_, ranked) = suggest(state, prompt, has_image)?;
    ranked
        .into_iter()
        .next()
        .map(|r| r.engine_id)
        .ok_or_else(|| ApiError::Conflict("no eligible engine".into()))
}

pub(crate) async fn route_suggest(
    State(state): State<AppState>,
    Json(req): Json<RouteSuggestRequest>,
) -> Result<Json<RouteSuggestResponse>, ApiError> {
    if req.prompt.trim().is_empty() {
        return Err(ApiError::BadRequest("prompt must not be empty".into()));
    }
    check_prompt(&req.prompt)?;
    let (task_type, ranked) = suggest(&state, Some(&req.prompt), req.has_image)?;
    Ok(Json(RouteSuggestResponse { task_type, ranked }))
}

pub(crate) async fn delete_stats(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    state.store.clear_stats()?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests;
