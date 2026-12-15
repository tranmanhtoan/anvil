use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    TurnStart,
    TextDelta,
    ToolCall,
    ToolResult,
    TurnComplete,
    Handoff,
    Rewind,
    ApprovalRequested,
    ApprovalResolved,
    BudgetWarning,
    Error,
    Failover,
    ModelSwitch,
    Cascade,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TurnStart => "turn_start",
            Self::TextDelta => "text_delta",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::TurnComplete => "turn_complete",
            Self::Handoff => "handoff",
            Self::Rewind => "rewind",
            Self::ApprovalRequested => "approval_requested",
            Self::ApprovalResolved => "approval_resolved",
            Self::BudgetWarning => "budget_warning",
            Self::Error => "error",
            Self::Failover => "failover",
            Self::ModelSwitch => "model_switch",
            Self::Cascade => "cascade",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "turn_start" => Some(Self::TurnStart),
            "text_delta" => Some(Self::TextDelta),
            "tool_call" => Some(Self::ToolCall),
            "tool_result" => Some(Self::ToolResult),
            "turn_complete" => Some(Self::TurnComplete),
            "handoff" => Some(Self::Handoff),
            "rewind" => Some(Self::Rewind),
            "approval_requested" => Some(Self::ApprovalRequested),
            "approval_resolved" => Some(Self::ApprovalResolved),
            "budget_warning" => Some(Self::BudgetWarning),
            "error" => Some(Self::Error),
            "failover" => Some(Self::Failover),
            "model_switch" => Some(Self::ModelSwitch),
            "cascade" => Some(Self::Cascade),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvent {
    pub seq: i64,
    pub session_id: String,
    pub kind: EventKind,
    pub payload: Value,
    pub shadow_sha: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Northbound AG-UI streaming frame emitted over SSE / WebSocket.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AgUiFrame {
    StateSnapshot {
        projects: Vec<crate::Project>,
        sessions: Vec<crate::Session>,
    },
    /// A session was created (HTTP, `ask`, or a spec wave).
    SessionCreated {
        session: crate::Session,
    },
    SessionEvent {
        event: SessionEvent,
    },
    SessionStatusChanged {
        session_id: String,
        status: crate::SessionStatus,
    },
    ApprovalRequested {
        approval: crate::Approval,
    },
    ApprovalResolved {
        approval: crate::Approval,
    },
    /// Phase-2 preflight result, pushed after `GET /v1/preflight` returned phase 1.
    PreflightUpdated {
        report: crate::PreflightReport,
    },
    Heartbeat {
        ts: DateTime<Utc>,
    },
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_kind_strings_round_trip_including_phase2_kinds() {
        for k in [
            EventKind::TurnStart,
            EventKind::Handoff,
            EventKind::Error,
            EventKind::Failover,
            EventKind::ModelSwitch,
            EventKind::Cascade,
        ] {
            assert_eq!(EventKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(EventKind::Failover.as_str(), "failover");
        assert_eq!(EventKind::ModelSwitch.as_str(), "model_switch");
        assert_eq!(EventKind::Cascade.as_str(), "cascade");
    }
}
