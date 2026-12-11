//! HTTP DTOs for the `/v1/specs` endpoints.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{AutonomyTier, SpecWaveState};

/// Selects the project: an existing `project_id`, or a folder (`root_path`, its git top-level
/// is registered on first use). `project_id` wins when both are given.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpecProjectRef {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecTaskView {
    pub key: String,
    pub title: String,
    /// 0-based wave index from the dependency layering.
    pub wave: usize,
    pub depends_on: Vec<String>,
    pub state: SpecWaveState,
    pub engine_id: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecView {
    pub id: String,
    pub spec_path: String,
    pub tasks: Vec<SpecTaskView>,
    pub wave_count: usize,
    pub requirement_count: usize,
    pub has_design: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecIssueView {
    pub spec_id: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecsResponse {
    pub project_id: String,
    pub specs: Vec<SpecView>,
    pub issues: Vec<SpecIssueView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunWaveRequest {
    #[serde(flatten)]
    pub project: SpecProjectRef,
    /// Engine that runs every task of the wave.
    pub engine_id: String,
    #[serde(default = "default_tier")]
    pub autonomy_tier: AutonomyTier,
    /// Keep running successive waves until nothing is ready or a task fails.
    #[serde(default)]
    pub all: bool,
}

fn default_tier() -> AutonomyTier {
    AutonomyTier::Medium
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRunReport {
    pub key: String,
    /// 1-based round of this call (a round is one wave of ready tasks).
    pub round: usize,
    /// `None` when the session could not be created.
    pub session_id: Option<String>,
    pub state: SpecWaveState,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunWaveResponse {
    pub spec_id: String,
    pub runs: Vec<TaskRunReport>,
    /// Tasks that are still not `done` after this call.
    pub remaining: usize,
}
