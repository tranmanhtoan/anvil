//! Level-1 endpoints: one-shot `ask`, the project's current session, `apply`, and settings.
//! `ask` reuses the regular `create_session` / `send_turn` handlers so turn logic lives in
//! one place.
use std::path::{Path, PathBuf};

use anvil_protocol::{
    AgUiFrame, ApplySessionResponse, AskRequest, AskResponse, CreateSessionRequest,
    CurrentResponse, EngineStatus, EventKind, PreflightReport, Project, SendTurnRequest, Session,
    SessionStatus, SettingsResponse, UpdateSettingsRequest, UxTier,
};
use anvil_worktree::WorktreeError;
use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;

use crate::{ApiError, AppState};

const UX_TIER_KEY: &str = "ux_tier";

/// Engines `ask` may pick on its own, best first. Mock is excluded: it edits nothing real.
const ASK_ENGINE_ORDER: &[&str] = &["claude-code", "codex", "kiro", "antigravity"];

pub(crate) fn pick_engine(report: &PreflightReport) -> Option<String> {
    ASK_ENGINE_ORDER
        .iter()
        .find(|id| {
            report.engines.iter().any(|e| {
                e.id == **id && matches!(e.status, EngineStatus::Ready | EngineStatus::WslAvailable)
            })
        })
        .map(|id| id.to_string())
}

fn tier(state: &AppState) -> Result<UxTier, ApiError> {
    Ok(state
        .store
        .get_setting(UX_TIER_KEY)?
        .and_then(|v| v.parse().ok())
        .and_then(UxTier::new)
        .unwrap_or(UxTier::DEFAULT))
}

/// The repo top-level containing `dir` (so `ask` works from a subdirectory).
async fn git_toplevel(dir: &Path) -> Result<PathBuf, ApiError> {
    let out = tokio::process::Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .await
        .map_err(|e| ApiError::Internal(format!("git: {e}")))?;
    if !out.status.success() {
        return Err(ApiError::BadRequest(format!(
            "{} is not inside a git repository. Anvil works on git projects: pick a project \
             folder that contains a .git directory (for example one project inside it), or run \
             `git init` in the folder first",
            dir.display()
        )));
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn find_project(state: &AppState, root: &Path) -> Result<Option<Project>, ApiError> {
    Ok(state
        .store
        .list_projects()?
        .into_iter()
        .find(|p| same_dir(Path::new(&p.root_path), root)))
}

/// The project for the git top-level of `root_path`, registered on first use.
pub(crate) async fn project_for_root(
    state: &AppState,
    root_path: &str,
) -> Result<Project, ApiError> {
    let root = git_toplevel(Path::new(root_path)).await?;
    if let Some(p) = find_project(state, &root)? {
        return Ok(p);
    }
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into());
    Ok(state
        .store
        .create_project(name, root.to_string_lossy(), "main")?)
}

#[derive(Deserialize)]
pub(crate) struct OpenProjectRequest {
    root_path: String,
}

/// `POST /v1/projects/open`: registers the git repository that contains `root_path` (a leading
/// `~/` is expanded) and returns it; opening the same repository again returns the same project.
pub(crate) async fn open_project(
    State(state): State<AppState>,
    Json(req): Json<OpenProjectRequest>,
) -> Result<Json<Project>, ApiError> {
    let raw = req.root_path.trim();
    let path = expand_home(raw);
    if path.is_empty() {
        return Err(ApiError::BadRequest(
            "enter the full path of a project folder, for example /Users/you/dev/my-project".into(),
        ));
    }
    if !Path::new(&path).is_dir() {
        return Err(ApiError::BadRequest(format!(
            "{path} is not an existing folder. Check the path for typos; `~/` is accepted for your home folder"
        )));
    }
    Ok(Json(project_for_root(&state, &path).await?))
}

/// Newest session of the project that has not been applied (sessions are listed newest first).
fn current_session(
    state: &AppState,
    project_id: &str,
    engine: Option<&str>,
) -> Result<Option<Session>, ApiError> {
    Ok(state
        .store
        .list_sessions(Some(project_id))?
        .into_iter()
        .find(|s| s.status != SessionStatus::Done && engine.is_none_or(|e| s.engine_id == e)))
}

pub(crate) async fn ask(
    State(state): State<AppState>,
    Json(req): Json<AskRequest>,
) -> Result<Json<AskResponse>, ApiError> {
    let project = project_for_root(&state, &req.root_path).await?;
    let existing = if req.new_session {
        None
    } else {
        current_session(&state, &project.id, req.engine_id.as_deref())?
    };
    let (session, created_session) = match existing {
        Some(s) => (s, false),
        None => {
            let engine_id = match req.engine_id {
                Some(e) => e,
                None => {
                    use anvil_adapters::probe::{ScanEnv, scan_phase1, scan_phase2};
                    let candidates: Vec<_> = state
                        .adapters
                        .list()
                        .into_iter()
                        .filter(|m| ASK_ENGINE_ORDER.contains(&m.id.as_str()))
                        .collect();
                    // Engines only; skip the local LLM port probe.
                    let env = ScanEnv {
                        llm_ports: Vec::new(),
                        ..ScanEnv::from_os(None)
                    };
                    let report =
                        scan_phase2(&candidates, scan_phase1(&candidates, &env).await).await;
                    pick_engine(&report).ok_or_else(|| {
                        ApiError::BadRequest(
                            "no coding agent is ready. Run `anvil doctor` to see what is \
                             missing, or pass --engine"
                                .into(),
                        )
                    })?
                }
            };
            let (_, Json(s)) = crate::create_session(
                State(state.clone()),
                Json(CreateSessionRequest {
                    project_id: project.id.clone(),
                    engine_id,
                    autonomy_tier: tier(&state)?.default_autonomy(),
                    budget_limit_usd: None,
                    route_prompt: None,
                    route_has_image: None,
                }),
            )
            .await?;
            (s, true)
        }
    };
    let Json(turn) = crate::send_turn(
        State(state.clone()),
        AxumPath(session.id.clone()),
        Json(SendTurnRequest {
            prompt: req.prompt,
            has_image: None,
            new_wave: None,
            cascade: None,
        }),
    )
    .await
    .map_err(|e| e.api)?;
    Ok(Json(AskResponse {
        project,
        session: turn.session.clone(),
        created_session,
        turn,
    }))
}

#[derive(Deserialize)]
pub(crate) struct CurrentQuery {
    root: String,
}

pub(crate) async fn current(
    State(state): State<AppState>,
    Query(q): Query<CurrentQuery>,
) -> Result<Json<CurrentResponse>, ApiError> {
    let Ok(root) = git_toplevel(Path::new(&q.root)).await else {
        return Ok(Json(CurrentResponse {
            project: None,
            session: None,
        }));
    };
    let project = find_project(&state, &root)?;
    let session = match &project {
        Some(p) => current_session(&state, &p.id, None)?,
        None => None,
    };
    Ok(Json(CurrentResponse { project, session }))
}

/// Records the qualifying added lines of an applied patch in the AI line ledger. A failure is
/// logged and never fails the apply; those lines then read as human.
pub(crate) fn record_ledger(state: &AppState, session: &anvil_protocol::Session, patch: &[u8]) {
    let lines = anvil_context::ledger::qualifying_line_hashes(&String::from_utf8_lossy(patch));
    if lines.is_empty() {
        return;
    }
    if let Err(e) = state.store.record_ledger(
        &session.project_id,
        Some(&session.id),
        Some(&session.engine_id),
        &lines,
    ) {
        tracing::warn!(
            "could not record the AI line ledger for session {}: {e}",
            session.id
        );
    }
}

/// Copies the session's changes into the user's working tree (uncommitted), then removes the
/// worktree, its branch and its shadow store. The session becomes `done`.
pub(crate) async fn apply_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<ApplySessionResponse>, ApiError> {
    let session = state.store.get_session(&id)?;
    match session.status {
        SessionStatus::Done => {
            return Err(ApiError::Conflict("this session was already applied to your project; start a new session for further changes".into()));
        }
        SessionStatus::Running => {
            return Err(ApiError::Conflict(
                "a turn is still running in this session; wait for it to finish, then apply".into(),
            ));
        }
        _ => {}
    }
    let project = state.store.get_project(&session.project_id)?;
    let root = PathBuf::from(&project.root_path);
    let wt = PathBuf::from(&session.worktree_path);
    let (patch, files) = state.worktrees.export_patch(&root, &wt)?;
    if patch.is_empty() {
        return Ok(Json(ApplySessionResponse {
            files: Vec::new(),
            applied: false,
        }));
    }
    state
        .worktrees
        .apply_to_root(&root, &patch)
        .map_err(|e| match e {
            WorktreeError::Git { stderr, .. } => ApiError::Conflict(format!(
                "the changes no longer apply cleanly to {}: {stderr}",
                root.display()
            )),
            other => other.into(),
        })?;
    record_ledger(&state, &session, &patch);
    state.worktrees.remove(&root, &wt)?;
    let ev = state.store.append_event(
        &session.id,
        EventKind::TurnComplete,
        json!({ "phase": "applied", "files": files }),
        None,
    )?;
    state.emit(AgUiFrame::SessionEvent { event: ev });
    state
        .store
        .update_session_status(&session.id, SessionStatus::Done)?;
    state.emit(AgUiFrame::SessionStatusChanged {
        session_id: session.id.clone(),
        status: SessionStatus::Done,
    });
    Ok(Json(ApplySessionResponse {
        files,
        applied: true,
    }))
}

/// `POST /v1/sessions/{id}/discard`: throws the session's work away. Removes the sandbox
/// copy, its branch and its shadow store; nothing reaches the user's project. The session
/// becomes `done`, like after `apply`, so it cannot take further turns.
pub(crate) async fn discard_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    let session = state.store.get_session(&id)?;
    match session.status {
        SessionStatus::Done => {
            return Err(ApiError::Conflict("session is already closed".into()));
        }
        SessionStatus::Running => {
            return Err(ApiError::Conflict(
                "a turn is still running in this session; wait for it to finish".into(),
            ));
        }
        _ => {}
    }
    let project = state.store.get_project(&session.project_id)?;
    state.worktrees.remove(
        Path::new(&project.root_path),
        Path::new(&session.worktree_path),
    )?;
    let ev = state.store.append_event(
        &session.id,
        EventKind::TurnComplete,
        json!({ "phase": "discarded" }),
        None,
    )?;
    state.emit(AgUiFrame::SessionEvent { event: ev });
    state
        .store
        .update_session_status(&session.id, SessionStatus::Done)?;
    state.emit(AgUiFrame::SessionStatusChanged {
        session_id: session.id,
        status: SessionStatus::Done,
    });
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/sessions/{id}/diff`: the session's changes against the user's HEAD, for review.
pub(crate) async fn session_diff(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<anvil_protocol::SessionDiffResponse>, ApiError> {
    let session = state.store.get_session(&id)?;
    if session.status == SessionStatus::Done {
        return Err(ApiError::Conflict(
            "session was applied; its worktree no longer exists".into(),
        ));
    }
    let project = state.store.get_project(&session.project_id)?;
    let (patch, files) = state.worktrees.export_patch(
        Path::new(&project.root_path),
        Path::new(&session.worktree_path),
    )?;
    Ok(Json(anvil_protocol::SessionDiffResponse {
        files,
        diff: String::from_utf8_lossy(&patch).into_owned(),
    }))
}

pub(crate) async fn get_settings(
    State(state): State<AppState>,
) -> Result<Json<SettingsResponse>, ApiError> {
    Ok(Json(SettingsResponse {
        ux_tier: tier(&state)?,
    }))
}

pub(crate) async fn update_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> Result<Json<SettingsResponse>, ApiError> {
    let t = UxTier::new(req.ux_tier)
        .ok_or_else(|| ApiError::BadRequest("ux_tier must be 1, 2, 3 or 4".into()))?;
    state.store.set_setting(UX_TIER_KEY, &t.0.to_string())?;
    Ok(Json(SettingsResponse { ux_tier: t }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_protocol::EngineProbe;

    fn report(engines: &[(&str, EngineStatus)]) -> PreflightReport {
        PreflightReport {
            phase: 2,
            elapsed_ms: 0,
            engines: engines
                .iter()
                .map(|(id, status)| EngineProbe {
                    id: id.to_string(),
                    display_name: id.to_string(),
                    command: None,
                    binary_path: None,
                    status: *status,
                    detail: String::new(),
                    config_files: Vec::new(),
                })
                .collect(),
            tools: Vec::new(),
            local_llms: Vec::new(),
        }
    }

    #[test]
    fn pick_engine_prefers_order_and_skips_unready_and_mock() {
        use EngineStatus::*;
        let r = report(&[
            ("mock", Builtin),
            ("antigravity", Ready),
            ("kiro", WslAvailable),
            ("codex", Unhealthy),
        ]);
        assert_eq!(pick_engine(&r).as_deref(), Some("kiro"));
        assert_eq!(
            pick_engine(&report(&[("mock", Builtin), ("codex", MissingBinary)])),
            None
        );
    }
}

#[derive(Deserialize)]
pub(crate) struct UpdateProject {
    name: Option<String>,
    root_path: Option<String>,
}
/// `PATCH /v1/projects/{id}`: changes the display name and/or the folder the project points
/// at (for example after moving it). Nothing inside either folder is touched.
pub(crate) async fn update_project(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateProject>,
) -> Result<Json<Project>, ApiError> {
    let mut project = state.store.get_project(&id)?;
    if let Some(name) = req.name.as_deref() {
        let name = name.trim();
        if name.is_empty() {
            return Err(ApiError::BadRequest(
                "the project name cannot be empty".into(),
            ));
        }
        project = state.store.rename_project(&id, name)?;
    }
    if let Some(raw) = req.root_path.as_deref() {
        let path = expand_home(raw.trim());
        if path.is_empty() {
            return Err(ApiError::BadRequest(
                "enter the full path of the project folder, for example /Users/you/dev/my-project"
                    .into(),
            ));
        }
        if !Path::new(&path).is_dir() {
            return Err(ApiError::BadRequest(format!(
                "{path} is not an existing folder. Check the path for typos; `~/` is accepted for your home folder"
            )));
        }
        let root = git_toplevel(Path::new(&path)).await?;
        if !same_dir(&root, Path::new(&project.root_path)) {
            if find_project(&state, &root)?.is_some() {
                return Err(ApiError::Conflict(format!(
                    "{} is already added as another project",
                    root.display()
                )));
            }
            if state
                .store
                .list_sessions(Some(&id))?
                .iter()
                .any(|s| s.status == SessionStatus::Running)
            {
                return Err(ApiError::Conflict(
                    "a turn is still running in this project; wait for it to finish, then change the folder".into(),
                ));
            }
            project = state.store.set_project_root(&id, &root.to_string_lossy())?;
        }
    }
    Ok(Json(project))
}
/// `DELETE /v1/projects/{id}`: forgets the project in Anvil. Open sessions lose their sandbox
/// copies; the user's folder is never touched.
pub(crate) async fn delete_project(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    let project = state.store.get_project(&id)?;
    let sessions = state.store.list_sessions(Some(&id))?;
    if sessions.iter().any(|s| s.status == SessionStatus::Running) {
        return Err(ApiError::Conflict(
            "a turn is still running in this project; wait for it to finish, then remove the project".into(),
        ));
    }
    for s in sessions.iter().filter(|s| s.status != SessionStatus::Done) {
        // Best effort: a sandbox that is already gone must not block removal.
        let _ = state
            .worktrees
            .remove(Path::new(&project.root_path), Path::new(&s.worktree_path));
    }
    state.store.delete_project(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

fn expand_home(raw: &str) -> String {
    match raw.strip_prefix("~/") {
        Some(rest) => match std::env::var_os("HOME") {
            Some(home) => Path::new(&home).join(rest).to_string_lossy().into_owned(),
            None => raw.to_string(),
        },
        None => raw.to_string(),
    }
}

/// Bytes under `path`, not following symlinks; unreadable entries count as 0.
fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    std::fs::read_dir(path)
        .map(|rd| rd.flatten().map(|e| dir_size(&e.path())).sum())
        .unwrap_or(0)
}

/// Free bytes on the filesystem holding `path` (`df -Pk`; `None` where `df` is missing).
fn free_bytes(path: &Path) -> Option<u64> {
    let out = std::process::Command::new("df")
        .args(["-Pk"])
        .arg(path)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let kib: u64 = text
        .lines()
        .nth(1)?
        .split_whitespace()
        .nth(3)?
        .parse()
        .ok()?;
    Some(kib * 1024)
}

/// `GET /v1/sessions/{id}/disk`: what the session's sandbox copy and shadow store occupy,
/// and how much space is left on that disk.
pub(crate) async fn session_disk(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<anvil_protocol::SessionDiskResponse>, ApiError> {
    let session = state.store.get_session(&id)?;
    if session.status == SessionStatus::Done {
        return Err(ApiError::Conflict(
            "session is closed; its sandbox is gone".into(),
        ));
    }
    let worktree = PathBuf::from(&session.worktree_path);
    let shadow = state
        .worktrees
        .open_shadow(&session.worktree_id, worktree.clone())?
        .shadow_dir()
        .to_path_buf();
    let res = tokio::task::spawn_blocking(move || anvil_protocol::SessionDiskResponse {
        worktree_bytes: dir_size(&worktree),
        shadow_bytes: dir_size(&shadow),
        free_bytes: free_bytes(&shadow),
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(Json(res))
}
