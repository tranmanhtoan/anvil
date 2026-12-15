use serde::{Deserialize, Serialize};

use crate::{
    AdapterManifest, AutonomyTier, CascadeStart, CascadeToggle, FailoverInfo, HandoffPacket,
    Project, Session, SessionEvent,
};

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
    /// With `engine_id = "auto"`: the prompt the router classifies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_has_image: Option<bool>,
}

fn default_autonomy() -> AutonomyTier {
    AutonomyTier::Low
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendTurnRequest {
    pub prompt: String,
    /// Labels the task as multimodal for statistics; no image bytes are transported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_image: Option<bool>,
    /// Starts a new Task Wave (skill snapshot refresh).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_wave: Option<bool>,
    /// `off` skips the cascade for this turn; `on` cannot enable a disabled setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cascade: Option<CascadeToggle>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendTurnResponse {
    pub session: Session,
    pub events: Vec<SessionEvent>,
    pub shadow_sha: Option<String>,
    /// Set when the turn ran on a different engine after a failover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover: Option<FailoverInfo>,
    /// Cascade run id or the reason none started (absent for Phase 2 callers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cascade: Option<CascadeStart>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase1_request_bodies_still_deserialize() {
        let r: SendTurnRequest = serde_json::from_str(r#"{"prompt":"hi"}"#).unwrap();
        assert_eq!((r.has_image, r.new_wave), (None, None));
        let c: CreateSessionRequest =
            serde_json::from_str(r#"{"project_id":"p","engine_id":"mock"}"#).unwrap();
        assert!(c.route_prompt.is_none() && c.route_has_image.is_none());
        assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"prompt":"hi"}"#);
    }

    #[test]
    fn phase1_turn_response_without_failover_deserializes() {
        let raw = r#"{"session":{"id":"s","project_id":"p","parent_session_id":null,"engine_id":"mock","native_session_id":null,"worktree_id":"w","worktree_path":"/w","autonomy_tier":"low","status":"done","budget_limit_usd":null,"spent_usd":0.0,"created_at":"2024-01-01T00:00:00Z"},"events":[],"shadow_sha":null}"#;
        let r: SendTurnResponse = serde_json::from_str(raw).unwrap();
        assert!(r.failover.is_none() && r.cascade.is_none());
        assert!(!serde_json::to_string(&r).unwrap().contains("failover"));
    }
}
