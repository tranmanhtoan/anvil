//! Wire types for the team roster, health, failover and task classification (Phase 2, feature 1).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRole {
    Lead,
    Deputy,
    Multimodal,
    Member,
}

impl TeamRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lead => "lead",
            Self::Deputy => "deputy",
            Self::Multimodal => "multimodal",
            Self::Member => "member",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "lead" => Some(Self::Lead),
            "deputy" => Some(Self::Deputy),
            "multimodal" => Some(Self::Multimodal),
            "member" => Some(Self::Member),
            _ => None,
        }
    }
}

/// `Probation` is derived at read time (a `Down` row whose cooldown has expired) and never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Healthy,
    Degraded,
    Down,
    Probation,
}

impl HealthStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Down => "down",
            Self::Probation => "probation",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "healthy" => Some(Self::Healthy),
            "degraded" => Some(Self::Degraded),
            "down" => Some(Self::Down),
            "probation" => Some(Self::Probation),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    Quota,
    RateLimited,
    AuthRequired,
    Transient,
    UserError,
}

impl FailureClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quota => "quota",
            Self::RateLimited => "rate_limited",
            Self::AuthRequired => "auth_required",
            Self::Transient => "transient",
            Self::UserError => "user_error",
        }
    }
}

impl FailureClass {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "quota" => Some(Self::Quota),
            "rate_limited" => Some(Self::RateLimited),
            "auth_required" => Some(Self::AuthRequired),
            "transient" => Some(Self::Transient),
            "user_error" => Some(Self::UserError),
            _ => None,
        }
    }
}

/// Stored health of one engine (one `engine_health` row). `status` is never `Probation`; that
/// value is derived from an expired `Down` row by the broker's `effective`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineHealth {
    pub status: HealthStatus,
    pub consecutive_failures: u32,
    pub cooldown_until: Option<i64>,
    pub down_count: u32,
    pub last_error_class: Option<FailureClass>,
}

impl Default for EngineHealth {
    fn default() -> Self {
        Self {
            status: HealthStatus::Healthy,
            consecutive_failures: 0,
            cooldown_until: None,
            down_count: 0,
            last_error_class: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskType {
    Code,
    Refactor,
    Test,
    Debug,
    Review,
    Docs,
    Research,
    Multimodal,
    Other,
}

impl TaskType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Refactor => "refactor",
            Self::Test => "test",
            Self::Debug => "debug",
            Self::Review => "review",
            Self::Docs => "docs",
            Self::Research => "research",
            Self::Multimodal => "multimodal",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RosterEntry {
    pub engine_id: String,
    pub role: TeamRole,
    pub enabled: bool,
    pub priority: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutRosterRequest {
    pub role: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub priority: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthView {
    pub status: HealthStatus,
    pub consecutive_failures: u32,
    pub cooldown_until: Option<i64>,
    pub last_error_class: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EngineStats {
    pub done: u64,
    pub failed: u64,
    pub mean_latency_ms: u64,
    pub p95_latency_ms: u64,
    pub cost_usd: f64,
    #[serde(default)]
    pub gate_passed: u64,
    #[serde(default)]
    pub gate_failed: u64,
}

/// One engine's results for one task type over a window (router input, read from SQLite).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub engine_id: String,
    pub task_type: String,
    pub done: u64,
    pub failed: u64,
    pub mean_latency_ms: f64,
    pub mean_cost_usd: f64,
}

/// `POST /v1/route/suggest` body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteSuggestRequest {
    pub prompt: String,
    #[serde(default)]
    pub has_image: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankedEngine {
    pub engine_id: String,
    pub score: f64,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteSuggestResponse {
    pub task_type: TaskType,
    pub ranked: Vec<RankedEngine>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineView {
    pub engine_id: String,
    pub display_name: String,
    pub vendor: String,
    pub installed: bool,
    pub role: Option<TeamRole>,
    pub enabled: bool,
    pub priority: i64,
    pub health: HealthView,
    pub stats7d: EngineStats,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailoverInfo {
    pub from_engine: String,
    pub to_engine: String,
    pub reason: String,
    pub from_session_id: String,
    pub to_session_id: String,
}

/// Returned next to the original error when a failover was tried and did not complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailoverAttempt {
    pub to_engine: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailoverRecord {
    pub id: i64,
    pub from_session_id: String,
    pub to_session_id: String,
    pub from_engine: String,
    pub to_engine: String,
    pub reason: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailoverMode {
    Auto,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSettings {
    pub failover_mode: FailoverMode,
    pub fail_threshold: u32,
    pub max_depth: u8,
    pub allow_local_to_cloud: bool,
}

impl Default for TeamSettings {
    fn default() -> Self {
        Self {
            failover_mode: FailoverMode::Auto,
            fail_threshold: 3,
            max_depth: 1,
            allow_local_to_cloud: false,
        }
    }
}

/// Body of `PUT /v1/team/settings`: a merge. Absent keys keep their stored value; unknown keys are rejected.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover_mode: Option<FailoverMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail_threshold: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_local_to_cloud: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<T: Serialize + for<'a> Deserialize<'a> + PartialEq + std::fmt::Debug>(v: T) {
        let json = serde_json::to_string(&v).unwrap();
        assert_eq!(serde_json::from_str::<T>(&json).unwrap(), v);
    }

    #[test]
    fn wire_types_round_trip() {
        round_trip(RosterEntry {
            engine_id: "kiro".into(),
            role: TeamRole::Lead,
            enabled: true,
            priority: 100,
            created_at: 1,
        });
        round_trip(FailoverInfo {
            from_engine: "a".into(),
            to_engine: "b".into(),
            reason: "quota".into(),
            from_session_id: "s1".into(),
            to_session_id: "s2".into(),
        });
        round_trip(FailoverAttempt {
            to_engine: "b".into(),
            error: "x".into(),
        });
        round_trip(FailoverRecord {
            id: 1,
            from_session_id: "s1".into(),
            to_session_id: "s2".into(),
            from_engine: "a".into(),
            to_engine: "b".into(),
            reason: "quota".into(),
            created_at: 5,
        });
        round_trip(TeamSettings::default());
        round_trip(HealthView {
            status: HealthStatus::Probation,
            consecutive_failures: 2,
            cooldown_until: Some(9),
            last_error_class: Some("quota".into()),
        });
        round_trip(EngineView {
            engine_id: "a".into(),
            display_name: "A".into(),
            vendor: "v".into(),
            installed: true,
            role: None,
            enabled: true,
            priority: 100,
            health: HealthView {
                status: HealthStatus::Healthy,
                consecutive_failures: 0,
                cooldown_until: None,
                last_error_class: None,
            },
            stats7d: EngineStats {
                done: 3,
                failed: 1,
                mean_latency_ms: 10,
                p95_latency_ms: 20,
                cost_usd: 0.5,
                gate_passed: 2,
                gate_failed: 1,
            },
        });
        round_trip(TeamSettingsPatch {
            max_depth: Some(2),
            ..Default::default()
        });
    }

    #[test]
    fn enums_use_snake_case_strings() {
        assert_eq!(
            serde_json::to_string(&TeamRole::Multimodal).unwrap(),
            "\"multimodal\""
        );
        assert_eq!(
            serde_json::to_string(&HealthStatus::Probation).unwrap(),
            "\"probation\""
        );
        assert_eq!(
            serde_json::to_string(&FailureClass::AuthRequired).unwrap(),
            "\"auth_required\""
        );
        assert_eq!(
            serde_json::to_string(&TaskType::Research).unwrap(),
            "\"research\""
        );
        assert_eq!(TeamRole::parse("deputy"), Some(TeamRole::Deputy));
        assert_eq!(TeamRole::parse("boss"), None);
        assert_eq!(HealthStatus::parse("down"), Some(HealthStatus::Down));
    }

    #[test]
    fn settings_patch_rejects_unknown_keys_and_allows_partial() {
        let p: TeamSettingsPatch =
            serde_json::from_str(r#"{"allow_local_to_cloud":true}"#).unwrap();
        assert_eq!(p.allow_local_to_cloud, Some(true));
        assert_eq!(p.max_depth, None);
        assert!(serde_json::from_str::<TeamSettingsPatch>(r#"{"bogus":1}"#).is_err());
    }
}
