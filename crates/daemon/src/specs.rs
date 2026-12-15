//! `/v1/specs` endpoints: scan `.kiro/specs/`, list task state, and run ready waves.
//!
//! A wave is the set of tasks whose dependencies are all `done`. Each task gets its own
//! session (isolated worktree); sessions are allocated one by one (git worktree creation is
//! not safe to run concurrently on one repo) and the turns then run in parallel.
//!
//! Known limit: a task's worktree starts from the user's HEAD, so it does not contain the
//! changes of upstream tasks. Merging them is the later "Refinery" step.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anvil_protocol::{
    CreateSessionRequest, Project, RunWaveRequest, RunWaveResponse, SendTurnRequest, SpecIssueView,
    SpecProjectRef, SpecTaskView, SpecView, SpecWaveState, SpecWaveTask, SpecsResponse,
    TaskRunReport,
};
use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use chrono::Utc;
use futures_util::future::join_all;

use crate::{ApiError, AppState, ux};

type StoredStates = HashMap<(String, String), SpecWaveTask>;

async fn resolve_project(state: &AppState, r: &SpecProjectRef) -> Result<Project, ApiError> {
    if let Some(id) = &r.project_id {
        return Ok(state.store.get_project(id)?);
    }
    match &r.root_path {
        Some(path) => ux::project_for_root(state, path).await,
        None => Err(ApiError::BadRequest(
            "project_id or root_path is required".into(),
        )),
    }
}

fn stored_states(state: &AppState, project_id: &str) -> Result<StoredStates, ApiError> {
    Ok(state
        .store
        .list_spec_waves(project_id)?
        .into_iter()
        .map(|w| ((w.spec_path.clone(), w.task_key.clone()), w))
        .collect())
}

/// A ticked checkbox in `tasks.md` finishes a task that is not running or verifying.
fn effective_state(stored: Option<&SpecWaveTask>, ticked: bool) -> SpecWaveState {
    match stored.map(|s| s.state) {
        None | Some(SpecWaveState::Pending | SpecWaveState::Blocked) if ticked => {
            SpecWaveState::Done
        }
        None => SpecWaveState::Pending,
        Some(s) => s,
    }
}

/// Writes one row per task so the database mirrors `tasks.md` dependencies and ticks.
fn sync_spec(
    state: &AppState,
    project_id: &str,
    spec: &anvil_spec::Spec,
    stored: &StoredStates,
) -> Result<(), ApiError> {
    for task in &spec.tasks {
        let old = stored.get(&(spec.spec_path.clone(), task.key.clone()));
        state.store.upsert_spec_wave(&SpecWaveTask {
            id: old
                .map(|o| o.id.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            project_id: project_id.to_string(),
            spec_path: spec.spec_path.clone(),
            task_key: task.key.clone(),
            depends_on: task.depends_on.clone(),
            assigned_engine: old.and_then(|o| o.assigned_engine.clone()),
            session_id: old.and_then(|o| o.session_id.clone()),
            state: effective_state(old, task.done),
        })?;
    }
    Ok(())
}

fn view(spec: &anvil_spec::Spec, stored: &StoredStates) -> SpecView {
    let wave_of: HashMap<&str, usize> = spec
        .waves
        .iter()
        .enumerate()
        .flat_map(|(i, keys)| keys.iter().map(move |k| (k.as_str(), i)))
        .collect();
    SpecView {
        id: spec.id.clone(),
        spec_path: spec.spec_path.clone(),
        wave_count: spec.waves.len(),
        requirement_count: spec.requirements.len(),
        has_design: spec.has_design,
        tasks: spec
            .tasks
            .iter()
            .map(|t| {
                let old = stored.get(&(spec.spec_path.clone(), t.key.clone()));
                SpecTaskView {
                    key: t.key.clone(),
                    title: t.title.clone(),
                    wave: wave_of.get(t.key.as_str()).copied().unwrap_or(0),
                    depends_on: t.depends_on.clone(),
                    state: effective_state(old, t.done),
                    engine_id: old.and_then(|o| o.assigned_engine.clone()),
                    session_id: old.and_then(|o| o.session_id.clone()),
                }
            })
            .collect(),
    }
}

async fn specs_response(
    state: &AppState,
    r: &SpecProjectRef,
    sync: bool,
) -> Result<SpecsResponse, ApiError> {
    let project = resolve_project(state, r).await?;
    let report = anvil_spec::scan(Path::new(&project.root_path));
    let stored = stored_states(state, &project.id)?;
    if sync {
        for spec in &report.specs {
            sync_spec(state, &project.id, spec, &stored)?;
        }
    }
    Ok(SpecsResponse {
        project_id: project.id,
        specs: report.specs.iter().map(|s| view(s, &stored)).collect(),
        issues: report
            .issues
            .into_iter()
            .map(|i| SpecIssueView {
                spec_id: i.spec_id,
                message: i.message,
            })
            .collect(),
    })
}

/// `POST /v1/specs/scan`: reads `.kiro/specs/` and records every task.
pub(crate) async fn scan_specs(
    State(state): State<AppState>,
    Json(req): Json<SpecProjectRef>,
) -> Result<Json<SpecsResponse>, ApiError> {
    Ok(Json(specs_response(&state, &req, true).await?))
}

/// `GET /v1/specs`: reads `.kiro/specs/` and overlays the recorded task state.
pub(crate) async fn list_specs(
    State(state): State<AppState>,
    Query(req): Query<SpecProjectRef>,
) -> Result<Json<SpecsResponse>, ApiError> {
    Ok(Json(specs_response(&state, &req, false).await?))
}

/// Keeps two `run-wave` calls from working on the same spec at once.
struct RunGuard {
    set: Arc<Mutex<HashSet<String>>>,
    key: String,
}

impl RunGuard {
    fn acquire(state: &AppState, key: String) -> Result<Self, ApiError> {
        let set = state.spec_runs.clone();
        if !set.lock().expect("spec_runs lock").insert(key.clone()) {
            return Err(ApiError::Conflict(
                "a wave of this spec is already running; wait for it to finish before starting another".into(),
            ));
        }
        Ok(Self { set, key })
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.set.lock().expect("spec_runs lock").remove(&self.key);
    }
}

/// `POST /v1/specs/{id}/run-wave`: runs every ready task in parallel, one session each.
pub(crate) async fn run_wave(
    State(state): State<AppState>,
    AxumPath(spec_id): AxumPath<String>,
    Json(req): Json<RunWaveRequest>,
) -> Result<Json<RunWaveResponse>, ApiError> {
    if state.adapters.get(&req.engine_id).is_none() {
        return Err(ApiError::BadRequest(format!(
            "unknown engine '{}'",
            req.engine_id
        )));
    }
    let project = resolve_project(&state, &req.project).await?;
    let report = anvil_spec::scan(Path::new(&project.root_path));
    if let Some(issue) = report.issues.iter().find(|i| i.spec_id == spec_id) {
        return Err(ApiError::BadRequest(format!(
            "spec '{spec_id}' is invalid: {}",
            issue.message
        )));
    }
    let spec = report
        .specs
        .into_iter()
        .find(|s| s.id == spec_id)
        .ok_or_else(|| {
            ApiError::NotFound(format!(
                "spec '{spec_id}' not found in {}",
                project.root_path
            ))
        })?;
    let _guard = RunGuard::acquire(&state, format!("{}:{}", project.id, spec.id))?;
    // One skill snapshot for the whole wave: every task session inherits it, so a toggle
    // between two tasks cannot change the prompt prefix mid-wave.
    let wave_skills = crate::packs_skills::live_skills(&state);
    sync_spec(
        &state,
        &project.id,
        &spec,
        &stored_states(&state, &project.id)?,
    )?;

    let mut runs = Vec::new();
    let mut round = 0;
    loop {
        let stored = stored_states(&state, &project.id)?;
        let done: HashSet<String> = spec
            .tasks
            .iter()
            .filter(|t| {
                effective_state(stored.get(&(spec.spec_path.clone(), t.key.clone())), t.done)
                    == SpecWaveState::Done
            })
            .map(|t| t.key.clone())
            .collect();
        let ready: Vec<_> = anvil_spec::ready(&spec.tasks, &done)
            .into_iter()
            .cloned()
            .collect();
        if ready.is_empty() {
            break;
        }
        round += 1;

        let mut launched = Vec::new();
        let mut failed = false;
        for task in ready {
            let row_of = |state_now: SpecWaveState, session_id: Option<String>| SpecWaveTask {
                id: stored
                    .get(&(spec.spec_path.clone(), task.key.clone()))
                    .map(|o| o.id.clone())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                project_id: project.id.clone(),
                spec_path: spec.spec_path.clone(),
                task_key: task.key.clone(),
                depends_on: task.depends_on.clone(),
                assigned_engine: Some(req.engine_id.clone()),
                session_id,
                state: state_now,
            };
            let started_at = Utc::now();
            let created = crate::create_session_with(
                &state,
                CreateSessionRequest {
                    project_id: project.id.clone(),
                    engine_id: req.engine_id.clone(),
                    autonomy_tier: req.autonomy_tier,
                    budget_limit_usd: None,
                    route_prompt: None,
                    route_has_image: None,
                },
                Some(&wave_skills),
            )
            .await;
            match created {
                Ok((_, Json(session))) => {
                    let row = row_of(SpecWaveState::Running, Some(session.id.clone()));
                    state.store.upsert_spec_wave(&row)?;
                    launched.push((task, row, started_at));
                }
                Err(e) => {
                    failed = true;
                    state
                        .store
                        .upsert_spec_wave(&row_of(SpecWaveState::Blocked, None))?;
                    runs.push(TaskRunReport {
                        key: task.key.clone(),
                        round,
                        session_id: None,
                        state: SpecWaveState::Blocked,
                        error: Some(e.message().to_string()),
                        started_at,
                        finished_at: Utc::now(),
                    });
                }
            }
        }

        let results = join_all(launched.into_iter().map(|(task, mut row, started_at)| {
            let state = state.clone();
            let spec_id = spec.id.clone();
            let spec_path = spec.spec_path.clone();
            async move {
                let session_id = row.session_id.clone().unwrap_or_default();
                let prompt = format!(
                    "{}\n\n[Anvil spec task {} of '{}'. Spec files are in {}/ (requirements.md, design.md, tasks.md).]",
                    task.title, task.key, spec_id, spec_path
                );
                let res = crate::send_turn(
                    State(state.clone()),
                    AxumPath(session_id.clone()),
                    Json(SendTurnRequest {
                        prompt,
                        has_image: None,
                        new_wave: None,
 cascade: None,
                    }),
                )
                .await;
                let (outcome, error) = match res {
                    Ok(_) => (SpecWaveState::Done, None),
                    Err(e) => (SpecWaveState::Blocked, Some(e.api.message().to_string())),
                };
                row.state = outcome;
                let saved = state.store.upsert_spec_wave(&row);
                (saved, TaskRunReport {
                    key: task.key,
                    round,
                    session_id: Some(session_id),
                    state: outcome,
                    error,
                    started_at,
                    finished_at: Utc::now(),
                })
            }
        }))
        .await;
        for (saved, report) in results {
            saved?;
            failed |= report.state == SpecWaveState::Blocked;
            runs.push(report);
        }
        #[cfg(test)]
        {
            let hook = state.wave_round_hook.lock().expect("wave hook").clone();
            if let Some(hook) = hook {
                hook(&state);
            }
        }
        if !req.all || failed {
            break;
        }
    }

    let stored = stored_states(&state, &project.id)?;
    let remaining = spec
        .tasks
        .iter()
        .filter(|t| {
            effective_state(stored.get(&(spec.spec_path.clone(), t.key.clone())), t.done)
                != SpecWaveState::Done
        })
        .count();
    Ok(Json(RunWaveResponse {
        spec_id: spec.id,
        runs,
        remaining,
    }))
}
