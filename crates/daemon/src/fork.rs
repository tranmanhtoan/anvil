//! Forking a session onto another engine: shared by `POST /v1/sessions/{id}/fork` and failover.

use std::path::{Path, PathBuf};

use anvil_protocol::{AgUiFrame, EventKind, HandoffPacket, Session};
use serde_json::json;

use crate::{ApiError, AppState};

pub(crate) struct ForkResult {
    pub session: Session,
    pub handoff: HandoffPacket,
}

/// Creates a child of `source` on `target_engine`, starting from `from_sha` (default: the latest
/// checkpoint), and records the `Handoff` event. The autonomy tier is inherited, never raised.
pub(crate) fn fork_core(
    state: &AppState,
    source: &Session,
    target_engine: &str,
    from_sha: Option<String>,
    goal: String,
    dead_ends: Vec<String>,
    budget_limit: Option<f64>,
) -> Result<ForkResult, ApiError> {
    let project = state.store.get_project(&source.project_id)?;
    let source_shadow = state
        .worktrees
        .open_shadow(&source.worktree_id, PathBuf::from(&source.worktree_path))?;

    let from_sha = match from_sha {
        Some(sha) => sha,
        None => state.store.latest_shadow_sha(&source.id)?.ok_or_else(|| {
            ApiError::BadRequest("source session has no shadow checkpoint".into())
        })?,
    };

    let events = state.store.list_events(&source.id, 0)?;
    let first_sha = events
        .iter()
        .find_map(|e| e.shadow_sha.as_deref())
        .unwrap_or(&from_sha);
    let files = source_shadow.changed_files(first_sha, Some(&from_sha))?;
    let diff_summary = source_shadow.diff(first_sha, Some(&from_sha))?;

    let forked_wt = state.worktrees.fork_from_shadow(
        Path::new(&project.root_path),
        &source_shadow,
        &from_sha,
    )?;

    let child = state.store.create_session(
        &project.id,
        Some(&source.id),
        target_engine,
        &forked_wt.id,
        &forked_wt.path.to_string_lossy(),
        source.autonomy_tier,
        budget_limit,
    )?;

    crate::packs_skills::inherit_session_skills(state, &source.id, &child.id)?;
    let handoff = HandoffPacket {
        source_session_id: source.id.clone(),
        source_engine_id: source.engine_id.clone(),
        goal,
        files,
        diff_summary,
        invariants: Vec::new(),
        dead_ends,
        shadow_sha: Some(forked_wt.initial_sha.clone()),
    };

    let ev = state.store.append_event(
        &child.id,
        EventKind::Handoff,
        serde_json::to_value(&handoff).unwrap_or(json!({})),
        Some(&forked_wt.initial_sha),
    )?;
    state.emit(AgUiFrame::SessionCreated {
        session: child.clone(),
    });
    state.emit(AgUiFrame::SessionEvent { event: ev });

    Ok(ForkResult {
        session: child,
        handoff,
    })
}

#[cfg(test)]
mod tests {
    use anvil_protocol::{ForkSessionRequest, SessionStatus};
    use axum::Json;
    use axum::extract::{Path as AxumPath, State};

    use super::*;
    use crate::test_support::{init_git_repo, make_session, state_with};
    use crate::turn::{Hop, execute_turn};

    #[tokio::test]
    async fn fork_core_matches_the_fork_route() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let extra = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        let state = state_with(data.path(), extra.path());
        let source = make_session(&state, repo.path(), "mock", Some(5.0));
        execute_turn(
            &state,
            source.clone(),
            "write:feature.rs:pub fn a() {}\n".into(),
            Hop::default(),
        )
        .await
        .unwrap();
        let source = state.store.get_session(&source.id).unwrap();
        assert_eq!(source.status, SessionStatus::Idle);

        let direct = fork_core(
            &state,
            &source,
            "kiro",
            None,
            "continue".into(),
            vec!["dead end".into()],
            source.budget_limit_usd,
        )
        .unwrap();
        let (_, Json(via_route)) = crate::fork_session(
            State(state.clone()),
            AxumPath(source.id.clone()),
            Json(ForkSessionRequest {
                target_engine_id: "kiro".into(),
                from_sha: None,
                goal: "continue".into(),
                dead_ends: vec!["dead end".into()],
            }),
        )
        .await
        .unwrap();

        let (a, b) = (direct.handoff, via_route.handoff);
        assert_eq!(a.source_session_id, b.source_session_id);
        assert_eq!(a.source_engine_id, b.source_engine_id);
        assert_eq!(a.goal, b.goal);
        assert_eq!(a.files, b.files);
        assert_eq!(a.diff_summary, b.diff_summary);
        assert_eq!(a.dead_ends, b.dead_ends);
        assert!(a.files.contains(&"feature.rs".to_string()));
        assert_eq!(
            direct.session.parent_session_id.as_deref(),
            Some(source.id.as_str())
        );
        assert_eq!(direct.session.autonomy_tier, source.autonomy_tier);
        assert_eq!(direct.session.budget_limit_usd, Some(5.0));
        assert_eq!(via_route.session.budget_limit_usd, Some(5.0));
    }
}
