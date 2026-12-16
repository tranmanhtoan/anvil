//! Baseline rule (design-review 1a): an adopted gate runs once on the unmodified project HEAD.
//! A cascade starts only when that baseline passed, so a gate that is red before the draft
//! (missing dependencies, a broken main) never counts against the local engine.
use std::path::Path;

use anvil_protocol::{GateOutcome, ProjectGate};

use super::cancel::Cancel;
use super::gate_runner::GateJob;
use crate::{ApiError, AppState};

/// Runs the project's active gate in a throwaway worktree of HEAD and stores the result
/// (`passed`, `failed` or `error`). A result for a gate that was replaced meanwhile is dropped.
pub(crate) async fn run(state: &AppState, project_id: &str) -> Result<ProjectGate, ApiError> {
    let gate = state
        .store
        .get_gate(project_id)?
        .ok_or_else(|| ApiError::NotFound("no active gate for this project".into()))?;
    let project = state.store.get_project(project_id)?;
    let (baseline, step) = measure(state, &gate, project_id, &project.root_path).await;
    match state.store.get_gate(project_id)? {
        Some(now) if now.adopted_at == gate.adopted_at && now.config == gate.config => {
            state
                .store
                .set_gate_baseline(project_id, baseline, step.as_deref())?;
        }
        _ => tracing::info!(
            project_id,
            "gate changed during its baseline run; result dropped"
        ),
    }
    state
        .store
        .get_gate(project_id)?
        .ok_or_else(|| ApiError::NotFound("no active gate for this project".into()))
}

async fn measure(
    state: &AppState,
    gate: &ProjectGate,
    project_id: &str,
    root: &str,
) -> (&'static str, Option<String>) {
    if let Err(why) = state.gate_runner.runnable() {
        tracing::info!(project_id, why, "baseline not run: gate unavailable");
        return ("error", None);
    }
    let lease = match state.worktrees.allocate(Path::new(root), None) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(project_id, error = %e, "baseline: cannot allocate a worktree");
            return ("error", None);
        }
    };
    let label = format!("baseline-{}", lease.id);
    let job = GateJob {
        cfg: &gate.config,
        worktree: &lease.path,
        project_id,
        project_root: Path::new(root),
        label: &label,
    };
    let res = state.gate_runner.run(&job, &Cancel::default()).await;
    if let Err(e) = state.worktrees.remove(Path::new(root), &lease.path) {
        tracing::warn!(project_id, error = %e, "baseline: worktree not removed");
    }
    match res.result {
        GateOutcome::Passed => ("passed", None),
        GateOutcome::Failed => ("failed", res.failed_step),
        GateOutcome::Error => ("error", None),
    }
}
