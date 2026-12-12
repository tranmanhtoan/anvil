use anvil_protocol::AutonomyTier;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    FsRead,
    FsWrite,
    ShellSafe,
    ShellBuild,
    GitPush,
    Network,
    /// A tool of an external service reached through the MCP gateway (Jira, Confluence...).
    /// Always asks a human, at every tier, unless the user chose "always allow" for it.
    Mcp,
}

impl ToolCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FsRead => "fs_read",
            Self::FsWrite => "fs_write",
            Self::ShellSafe => "shell_safe",
            Self::ShellBuild => "shell_build",
            Self::GitPush => "git_push",
            Self::Network => "network",
            Self::Mcp => "mcp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    RequireApproval,
    Deny,
}

/// Autonomy matrix. `git_push` always needs a human, even at `high`.
pub fn evaluate(tier: AutonomyTier, cat: ToolCategory) -> PolicyDecision {
    use PolicyDecision::*;
    use ToolCategory::*;
    match (tier, cat) {
        (_, FsRead) => Allow,
        (_, Mcp) => RequireApproval,
        (AutonomyTier::ReadOnly, _) => Deny,
        (_, GitPush) => RequireApproval,
        (AutonomyTier::Low, _) => RequireApproval,
        (AutonomyTier::Medium, FsWrite | ShellSafe | ShellBuild) => Allow,
        (AutonomyTier::Medium, Network) => RequireApproval,
        (AutonomyTier::High, _) => Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix() {
        use AutonomyTier::*;
        use PolicyDecision::*;
        use ToolCategory::*;
        assert_eq!(evaluate(ReadOnly, FsRead), Allow);
        assert_eq!(evaluate(ReadOnly, FsWrite), Deny);
        assert_eq!(evaluate(Low, ShellSafe), RequireApproval);
        assert_eq!(evaluate(Medium, ShellBuild), Allow);
        assert_eq!(evaluate(Medium, Network), RequireApproval);
        assert_eq!(evaluate(High, Network), Allow);
        assert_eq!(evaluate(High, GitPush), RequireApproval);
        assert_eq!(evaluate(High, Mcp), RequireApproval);
        assert_eq!(evaluate(ReadOnly, Mcp), RequireApproval);
    }
}
