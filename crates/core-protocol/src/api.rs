use serde::{Deserialize, Serialize};

use crate::{AdapterManifest, AutonomyTier, HandoffPacket, Project, Session, SessionEvent};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub telemetry: String,
    pub adapters_loaded: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    pub root_path: String,
    #[serde(default)]
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub project_id: String,
    pub engine_id: String,
    #[serde(default = "default_autonomy")]
    pub autonomy_tier: AutonomyTier,
    #[serde(default)]
    pub budget_limit_usd: Option<f64>,
}

fn default_autonomy() -> AutonomyTier {
    AutonomyTier::Low
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendTurnRequest {
    pub prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendTurnResponse {
    pub session: Session,
    pub events: Vec<SessionEvent>,
    pub shadow_sha: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RewindRequest {
    pub target_sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RewindResponse {
    pub session_id: String,
    pub restored_sha: String,
    pub new_checkpoint_sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForkSessionRequest {
    pub target_engine_id: String,
    pub from_sha: Option<String>,
    pub goal: String,
    #[serde(default)]
    pub dead_ends: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForkSessionResponse {
    pub session: Session,
    pub handoff: HandoffPacket,
}

/// Disk space used by a session's sandbox copy and shadow store.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDiskResponse {
    pub worktree_bytes: u64,
    pub shadow_bytes: u64,
    /// Free space on that disk, when the platform can tell.
    pub free_bytes: Option<u64>,
}

/// Everything a session changed in its worktree since it forked from the user's HEAD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDiffResponse {
    pub files: Vec<String>,
    /// Unified diff text (binary files appear as `GIT binary patch` blocks).
    pub diff: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdaptersResponse {
    pub adapters: Vec<AdapterManifest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateSnapshotResponse {
    pub projects: Vec<Project>,
    pub sessions: Vec<Session>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterHealth {
    pub id: String,
    /// The engine binary was found and started.
    pub installed: bool,
    /// The healthcheck command exited 0 within its timeout.
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdaptersHealthResponse {
    pub adapters: Vec<AdapterHealth>,
}
