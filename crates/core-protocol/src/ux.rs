//! Level-1 ("beginner") UX types: one-shot ask, apply, tiers, and the default data dir.
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{AutonomyTier, Project, SendTurnResponse, Session};

/// Progressive-disclosure level (1 = beginner … 4 = scriptable control plane).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UxTier(pub u8);

impl UxTier {
    pub const DEFAULT: Self = Self(1);

    pub fn new(level: u8) -> Option<Self> {
        (1..=4).contains(&level).then_some(Self(level))
    }

    /// Autonomy for sessions created by `anvil ask` at this tier.
    // ponytail: tier 3 maps to `medium` until `AutonomyTier::SmartAuto` exists.
    pub fn default_autonomy(self) -> AutonomyTier {
        match self.0 {
            1 => AutonomyTier::Low,
            2 | 3 => AutonomyTier::Medium,
            _ => AutonomyTier::High,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsResponse {
    pub ux_tier: UxTier,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSettingsRequest {
    pub ux_tier: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AskRequest {
    /// Project directory (a git repo). Registered on first use.
    pub root_path: String,
    pub prompt: String,
    /// Engine for a new session. `None` picks the first ready engine.
    #[serde(default)]
    pub engine_id: Option<String>,
    /// Start a new session even if the project has an open one.
    #[serde(default)]
    pub new_session: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AskResponse {
    pub project: Project,
    pub session: Session,
    pub created_session: bool,
    pub turn: SendTurnResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurrentResponse {
    pub project: Option<Project>,
    /// Newest session of the project that has not been applied yet.
    pub session: Option<Session>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplySessionResponse {
    /// Files changed in the user's working tree (left uncommitted).
    pub files: Vec<String>,
    /// False when the session had no changes; the worktree is kept in that case.
    pub applied: bool,
}

/// Per-user data dir shared by `anvild` and `anvil` when `--data-dir` is not given:
/// `%LOCALAPPDATA%\anvil` (Windows), `~/Library/Application Support/anvil` (macOS),
/// `$XDG_DATA_HOME/anvil` or `~/.local/share/anvil` (other unix).
pub fn default_data_dir() -> PathBuf {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library").join("Application Support"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local").join("share")))
    };
    base.map(|b| b.join("anvil"))
        .unwrap_or_else(|| PathBuf::from(".anvil-dev"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_validate_and_map_to_autonomy() {
        assert!(UxTier::new(0).is_none() && UxTier::new(5).is_none());
        assert_eq!(UxTier::DEFAULT.default_autonomy(), AutonomyTier::Low);
        assert_eq!(
            UxTier::new(2).unwrap().default_autonomy(),
            AutonomyTier::Medium
        );
        assert_eq!(
            UxTier::new(4).unwrap().default_autonomy(),
            AutonomyTier::High
        );
    }

    #[test]
    fn default_data_dir_ends_with_anvil() {
        assert!(
            default_data_dir().ends_with("anvil") || default_data_dir().ends_with(".anvil-dev")
        );
    }
}
