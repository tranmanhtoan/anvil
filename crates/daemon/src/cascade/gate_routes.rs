//! Project gate routes: view with trust state, adopt, clear, baseline and a one-off session run.
use std::path::Path;

use anvil_protocol::{GateConfig, GateResult, GateTrust, GateView, Project, PutGateRequest};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;

use super::cancel::Cancel;
use super::gate_cfg::{MAX_BODY, parse_toml, validate};
use super::gate_runner::GateJob;
use super::{baseline, detect, guard_no_running_cascade, parse_json};
use crate::auth::sha256_hex;
use crate::turn::unix_now;
use crate::{ApiError, AppState};

const GATE_FILE: &str = ".anvil/gate.toml";

/// Reads a small text file of the project; `None` when absent, oversized or not UTF-8.
fn read_small(root: &Path, rel: &str) -> Option<String> {
    let p = root.join(rel);
    let meta = std::fs::metadata(&p).ok()?;
    if !meta.is_file() || meta.len() > 256 * 1024 {
        return None;
    }
    std::fs::read_to_string(p).ok()
}

/// What `.anvil/gate.toml` holds right now. `sha` is set whenever the file was readable.
#[derive(Default)]
struct FileState {
    cfg: Option<GateConfig>,
    error: Option<String>,
    sha: Option<String>,
}

fn read_gate_file(root: &Path) -> FileState {
    let p = root.join(GATE_FILE);
    let Ok(meta) = std::fs::metadata(&p) else {
        return FileState::default();
    };
    if meta.len() > MAX_BODY as u64 {
        return FileState {
            error: Some("gate file is larger than 64 KiB".into()),
            ..Default::default()
        };
    }
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) => {
            return FileState {
                error: Some(format!("cannot read gate file: {e}")),
                ..Default::default()
            };
        }
    };
    let sha = Some(sha256_hex(&text));
    match parse_toml(&text) {
        Ok(cfg) => FileState {
            cfg: Some(cfg),
            error: None,
            sha,
        },
        Err(e) => FileState {
            cfg: None,
            error: Some(e),
            sha,
        },
    }
}

fn view(state: &AppState, project: &Project) -> Result<GateView, ApiError> {
    let root = Path::new(&project.root_path);
    let file = read_gate_file(root);
    let active = state.store.get_gate(&project.id)?;
    let trust = match &active {
        None => GateTrust::None,
        Some(g) if g.source == "file" && g.file_sha256 != file.sha => GateTrust::Changed,
        Some(_) => GateTrust::Trusted,
    };
    let runnable = state.gate_runner.runnable();
    Ok(GateView {
        active,
        runnable: runnable.is_ok(),
        runnable_reason: runnable.err(),
        trust,
        detected: detect::detect(&|n| read_small(root, n)),
        file: file.cfg,
        file_error: file.error,
    })
}

pub(crate) async fn get(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<GateView>, ApiError> {
    let project = state.store.get_project(&id)?;
    Ok(Json(view(&state, &project)?))
}

pub(crate) async fn put(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Result<Json<GateView>, ApiError> {
    if body.len() > MAX_BODY {
        return Err(ApiError::TooLarge("gate body is larger than 64 KiB".into()));
    }
    let req: PutGateRequest = parse_json(&body)?;
    validate(&req.config).map_err(ApiError::BadRequest)?;
    let project = state.store.get_project(&id)?;
    let sha = match req.source.as_str() {
        "inline" | "detected" => None,
        "file" => {
            let f = read_gate_file(Path::new(&project.root_path));
            if let Some(e) = f.error {
                return Err(ApiError::BadRequest(format!("gate file: {e}")));
            }
            let Some(cfg) = f.cfg else {
                return Err(ApiError::BadRequest(format!(
                    "no {GATE_FILE} in the project"
                )));
            };
            if cfg != req.config {
                return Err(ApiError::Conflict("gate file changed; re-read".into()));
            }
            f.sha
        }
        _ => {
            return Err(ApiError::BadRequest(
                "source must be file, detected or inline".into(),
            ));
        }
    };
    state
        .store
        .put_gate(&id, &req.config, &req.source, sha.as_deref(), unix_now())?;
    // The baseline can take minutes; adoption returns at once with `baseline: null`.
    let bg = state.clone();
    tokio::spawn(async move {
        if let Err(e) = baseline::run(&bg, &id).await {
            tracing::warn!(error = ?e, "gate baseline run failed");
        }
    });
    Ok(Json(view(&state, &project)?))
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    state.store.get_project(&id)?;
    state.store.delete_gate(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Runs the baseline now and returns the gate with its result (blocks until the gate ends).
pub(crate) async fn run_baseline(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<anvil_protocol::ProjectGate>, ApiError> {
    state.store.get_project(&id)?;
    Ok(Json(baseline::run(&state, &id).await?))
}

/// Runs the active gate once on a session worktree. Touches no statistics and no run.
pub(crate) async fn run_session_gate(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<GateResult>, ApiError> {
    let session = state.store.get_session(&id)?;
    let gate = state
        .store
        .get_gate(&session.project_id)?
        .ok_or_else(|| ApiError::NotFound("no active gate for this project".into()))?;
    guard_no_running_cascade(&state, &id)?;
    state
        .gate_runner
        .runnable()
        .map_err(|e| ApiError::Conflict(format!("gate_unavailable: {e}")))?;
    let project = state.store.get_project(&session.project_id)?;
    let label = format!("session-{}", uuid::Uuid::new_v4().simple());
    let job = GateJob {
        cfg: &gate.config,
        worktree: Path::new(&session.worktree_path),
        project_id: &project.id,
        project_root: Path::new(&project.root_path),
        label: &label,
    };
    Ok(Json(state.gate_runner.run(&job, &Cancel::default()).await))
}
