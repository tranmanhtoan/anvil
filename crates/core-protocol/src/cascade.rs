//! Phase 2b cascade wire types: project gates, run views, escalation packet. All additive.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Lint,
    Typecheck,
    Test,
    Custom,
}

impl StepKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Typecheck => "typecheck",
            Self::Test => "test",
            Self::Custom => "custom",
        }
    }
}

/// One gate step. The same shape is used in the API (JSON) and in `.anvil/gate.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateStep {
    pub name: String,
    pub kind: StepKind,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<u32>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateConfig {
    pub version: u32,
    #[serde(default = "yes")]
    pub fail_fast: bool,
    #[serde(rename = "step")]
    pub steps: Vec<GateStep>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateOutcome {
    Passed,
    Failed,
    Error,
}

impl GateOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Passed,
    Failed,
    Skipped,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepResult {
    pub name: String,
    pub kind: StepKind,
    pub status: StepStatus,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub timed_out: bool,
    #[serde(default)]
    pub duration_ms: u64,
}

/// A failing step reduced to what a repair prompt or an escalation packet may carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailingTrace {
    pub step: String,
    pub kind: StepKind,
    pub argv: Vec<String>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub first_error_lines: Vec<String>,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateResult {
    pub result: GateOutcome,
    #[serde(default)]
    pub failed_step: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub timed_out: bool,
    pub duration_ms: u64,
    pub steps: Vec<StepResult>,
    #[serde(default)]
    pub trace: Option<FailingTrace>,
    /// Set when `error`: why the gate could not run (never a code failure).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Escalation {
    Manual,
    Auto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CascadeSettings {
    pub enabled: bool,
    pub threshold: u8,
    pub escalation: Escalation,
    pub allow_cloud: bool,
    pub oracle_engine: Option<String>,
    pub oracle_budget_usd: f64,
    pub max_packet_bytes: u32,
    pub max_oracle_calls_per_turn: u8,
    pub oracle_timeout_s: u32,
}

impl Default for CascadeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold: 2,
            escalation: Escalation::Manual,
            allow_cloud: false,
            oracle_engine: None,
            oracle_budget_usd: 1.0,
            max_packet_bytes: 32_768,
            max_oracle_calls_per_turn: 2,
            oracle_timeout_s: 600,
        }
    }
}

/// `PUT /v1/cascade/settings` merge patch: absent keys keep their stored value.
/// `oracle_engine: null` clears it, an absent key keeps it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CascadeSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation: Option<Escalation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_cloud: Option<bool>,
    #[serde(
        default,
        deserialize_with = "some_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub oracle_engine: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oracle_budget_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_packet_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_oracle_calls_per_turn: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oracle_timeout_s: Option<u32>,
}

fn some_nullable<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// Final result of a run. `None` in the run view while the run is not `finished`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Passed,
    Repaired,
    EscalatedPassed,
    EscalatedFailed,
    Exhausted,
    GateError,
    Aborted,
    Cancelled,
    Superseded,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Repaired => "repaired",
            Self::EscalatedPassed => "escalated_passed",
            Self::EscalatedFailed => "escalated_failed",
            Self::Exhausted => "exhausted",
            Self::GateError => "gate_error",
            Self::Aborted => "aborted",
            Self::Cancelled => "cancelled",
            Self::Superseded => "superseded",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(s.into())).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CascadeState {
    Running,
    AwaitingEscalation,
    Finished,
}

impl CascadeState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::AwaitingEscalation => "awaiting_escalation",
            Self::Finished => "finished",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(s.into())).ok()
    }
}

/// Why no cascade started for a turn (returned in the turn response, never stored).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    Disabled,
    TurnOff,
    NonLocalEngine,
    OracleSession,
    NoGate,
    GateUnavailable,
    /// The project's gate already failed on the unmodified project (baseline run).
    GateBaselineFailing,
    NoChanges,
}

/// `cascade` field of the turn response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CascadeStart {
    Started { run_id: String },
    Skipped { skipped: SkipReason },
}

/// Optional `cascade` field on the turn request: it can only tighten (`off`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CascadeToggle {
    On,
    Off,
}

/// The adopted gate of a project (`project_gates`), with the result of its baseline run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectGate {
    pub project_id: String,
    pub config: GateConfig,
    /// `file`, `detected` or `inline`.
    pub source: String,
    pub file_sha256: Option<String>,
    pub adopted_at: i64,
    /// `passed`, `failed` or `error` once the gate ran on the unmodified project; `None` before.
    pub baseline: Option<String>,
    pub baseline_failed_step: Option<String>,
}

/// Trust state of a project's gate (`GET /v1/projects/{id}/gate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateTrust {
    None,
    Trusted,
    Changed,
}

/// `GET /v1/projects/{id}/gate`: the adopted gate plus what could be adopted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateView {
    pub active: Option<ProjectGate>,
    pub runnable: bool,
    pub runnable_reason: Option<String>,
    pub trust: GateTrust,
    pub detected: Option<GateConfig>,
    pub file: Option<GateConfig>,
    pub file_error: Option<String>,
}

/// `PUT /v1/projects/{id}/gate` body. `source` is `file`, `detected` or `inline`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutGateRequest {
    pub source: String,
    pub config: GateConfig,
}

/// Row of `cascade_gate_runs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CascadeGateRun {
    pub id: i64,
    pub run_id: String,
    pub seq: u32,
    pub session_id: String,
    pub result: GateOutcome,
    pub failed_step: Option<String>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub steps: Vec<StepResult>,
    pub trace: Option<FailingTrace>,
    pub stats_row_id: Option<i64>,
    /// The draft changed a file the gate invokes (`package.json`, `Makefile`, ...).
    pub gate_inputs_changed: bool,
    pub started_at: i64,
}

/// Row of `cascade_oracle_calls` (egress audit; no foreign keys, survives session deletion).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OracleCall {
    pub id: i64,
    /// `escalation` or `advice`.
    pub kind: String,
    pub run_id: Option<String>,
    pub session_id: String,
    pub child_session_id: Option<String>,
    pub withheld_files: Vec<String>,
    pub oracle_engine: String,
    pub vendor: String,
    /// `local` or `cloud`.
    pub locality: String,
    /// `auto`, `manual_confirmed`, `tool_allow_cloud` or `local`.
    pub consent: String,
    pub packet_sha256: String,
    pub packet_bytes: u64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CascadeRunView {
    pub id: String,
    pub session_id: String,
    pub project_id: String,
    pub engine_id: String,
    pub task_type: String,
    pub state: CascadeState,
    pub verdict: Option<Verdict>,
    pub reason: Option<String>,
    pub threshold: u8,
    pub gate_failures: u8,
    pub base_sha: String,
    pub oracle_engine: Option<String>,
    pub child_session_id: Option<String>,
    pub packet_sha256: Option<String>,
    pub packet_bytes: Option<u64>,
    /// The packet body; filled only for `?include=packet`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packet: Option<String>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    #[serde(default)]
    pub gate_runs: Vec<CascadeGateRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacketAttempt {
    pub n: u32,
    pub kind: String,
    pub engine: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolChange {
    pub change: String,
    pub kind: String,
    pub name: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacketFile {
    pub path: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbols: Option<Vec<SymbolChange>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_hunk: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmittedFile {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacketDiff {
    pub files: Vec<PacketFile>,
    #[serde(default)]
    pub omitted_files: Vec<OmittedFile>,
}

/// Field order is the serialization order (fixed, no timestamps, no absolute paths).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscalationPacket {
    pub v: u32,
    pub goal: String,
    pub attempts: Vec<PacketAttempt>,
    pub diff: PacketDiff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<FailingTrace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_trace: Option<FailingTrace>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step() -> GateStep {
        GateStep {
            name: "t".into(),
            kind: StepKind::Test,
            argv: vec!["cargo".into(), "test".into()],
            cwd: None,
            timeout_s: None,
        }
    }

    #[test]
    fn gate_config_toml_and_json_share_one_shape() {
        let toml_src =
            "version = 1\n[[step]]\nname = \"t\"\nkind = \"test\"\nargv = [\"cargo\", \"test\"]\n";
        let from_toml: GateConfig = toml::from_str(toml_src).unwrap();
        assert!(from_toml.fail_fast);
        let json = serde_json::to_string(&from_toml).unwrap();
        let from_json: GateConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(from_toml, from_json);
        assert_eq!(from_json.steps, vec![step()]);
        assert!(toml::from_str::<GateConfig>("version = 1\nbogus = 1\nstep = []").is_err());
    }

    #[test]
    fn settings_defaults_and_patch_semantics() {
        let d = CascadeSettings::default();
        assert_eq!(
            (d.threshold, d.oracle_timeout_s, d.enabled),
            (2, 600, false)
        );
        let keep: CascadeSettingsPatch = serde_json::from_str("{}").unwrap();
        let clear: CascadeSettingsPatch =
            serde_json::from_str(r#"{"oracle_engine":null}"#).unwrap();
        let set: CascadeSettingsPatch = serde_json::from_str(r#"{"oracle_engine":"x"}"#).unwrap();
        assert_eq!(keep.oracle_engine, None);
        assert_eq!(clear.oracle_engine, Some(None));
        assert_eq!(set.oracle_engine, Some(Some("x".into())));
        assert!(serde_json::from_str::<CascadeSettingsPatch>(r#"{"bogus":1}"#).is_err());
    }

    #[test]
    fn verdict_state_skip_and_start_round_trip() {
        for v in [
            Verdict::Repaired,
            Verdict::EscalatedPassed,
            Verdict::Superseded,
        ] {
            assert_eq!(Verdict::parse(v.as_str()), Some(v));
        }
        assert_eq!(
            CascadeState::parse("awaiting_escalation"),
            Some(CascadeState::AwaitingEscalation)
        );
        assert_eq!(Verdict::parse("nope"), None);
        let s = serde_json::to_string(&CascadeStart::Skipped {
            skipped: SkipReason::GateBaselineFailing,
        })
        .unwrap();
        assert_eq!(s, r#"{"skipped":"gate_baseline_failing"}"#);
        let a: CascadeStart = serde_json::from_str(r#"{"run_id":"r1"}"#).unwrap();
        assert_eq!(
            a,
            CascadeStart::Started {
                run_id: "r1".into()
            }
        );
        assert_eq!(
            serde_json::from_str::<CascadeStart>(&s).unwrap(),
            CascadeStart::Skipped {
                skipped: SkipReason::GateBaselineFailing
            }
        );
    }

    #[test]
    fn phase2_engine_stats_json_without_gate_counts_deserializes() {
        let raw = r#"{"done":1,"failed":0,"mean_latency_ms":5,"p95_latency_ms":6,"cost_usd":0.1}"#;
        let st: crate::EngineStats = serde_json::from_str(raw).unwrap();
        assert_eq!((st.gate_passed, st.gate_failed), (0, 0));
    }

    #[test]
    fn packet_serializes_in_declared_order() {
        let p = EscalationPacket {
            v: 1,
            goal: "g".into(),
            attempts: vec![PacketAttempt {
                n: 1,
                kind: "draft".into(),
                engine: "local".into(),
            }],
            diff: PacketDiff::default(),
            trace: None,
            earlier_trace: None,
        };
        let s = serde_json::to_string(&p).unwrap();
        assert!(s.starts_with(r#"{"v":1,"goal":"g","attempts":["#));
        assert_eq!(serde_json::from_str::<EscalationPacket>(&s).unwrap(), p);
    }
}
