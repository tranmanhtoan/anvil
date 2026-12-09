use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub default_branch: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyTier {
    ReadOnly,
    Low,
    Medium,
    High,
}

impl AutonomyTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read_only" | "read-only" => Some(Self::ReadOnly),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Running,
    NeedsAttention,
    Paused,
    Failed,
    Done,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::NeedsAttention => "needs_attention",
            Self::Paused => "paused",
            Self::Failed => "failed",
            Self::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "idle" => Some(Self::Idle),
            "running" => Some(Self::Running),
            "needs_attention" => Some(Self::NeedsAttention),
            "paused" => Some(Self::Paused),
            "failed" => Some(Self::Failed),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub project_id: String,
    pub parent_session_id: Option<String>,
    pub engine_id: String,
    pub native_session_id: Option<String>,
    pub worktree_id: String,
    pub worktree_path: String,
    pub autonomy_tier: AutonomyTier,
    pub status: SessionStatus,
    pub budget_limit_usd: Option<f64>,
    pub spent_usd: f64,
    pub created_at: DateTime<Utc>,
}

/// Structured cross-engine handoff packet (replaces lossy compaction).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffPacket {
    pub source_session_id: String,
    pub source_engine_id: String,
    pub goal: String,
    pub files: Vec<String>,
    pub diff_summary: String,
    pub invariants: Vec<String>,
    pub dead_ends: Vec<String>,
    pub shadow_sha: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecWaveState {
    Pending,
    Queued,
    Running,
    Verifying,
    Done,
    Blocked,
}

impl SpecWaveState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Done => "done",
            Self::Blocked => "blocked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "verifying" => Some(Self::Verifying),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecWaveTask {
    pub id: String,
    pub project_id: String,
    pub spec_path: String,
    pub task_key: String,
    pub depends_on: Vec<String>,
    pub assigned_engine: Option<String>,
    pub session_id: Option<String>,
    pub state: SpecWaveState,
}
