use serde::{Deserialize, Serialize};

/// Readiness of one engine as seen by the preflight scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineStatus {
    /// Runs inside anvild (mock, local harness); nothing to install.
    Builtin,
    /// Phase 1 found the binary on PATH; phase 2 has not verified it yet.
    Detected,
    /// Healthcheck passed.
    Ready,
    /// Binary not found.
    MissingBinary,
    /// Not on the Windows PATH, but the healthcheck passed inside WSL.
    WslAvailable,
    /// Binary found but the healthcheck failed or timed out.
    Unhealthy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineProbe {
    pub id: String,
    pub display_name: String,
    pub command: Option<String>,
    pub binary_path: Option<String>,
    pub status: EngineStatus,
    pub detail: String,
    /// Existing config/auth paths for this engine. Only existence is checked; contents are
    /// never read.
    pub config_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolProbe {
    pub name: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalLlmProbe {
    pub name: String,
    pub base_url: String,
    /// The port answered `GET /v1/models` with an OpenAI-style model list.
    pub reachable: bool,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightReport {
    /// 1 = instant filesystem/port scan, 2 = healthchecks done.
    pub phase: u8,
    pub elapsed_ms: u64,
    pub engines: Vec<EngineProbe>,
    pub tools: Vec<ToolProbe>,
    pub local_llms: Vec<LocalLlmProbe>,
}
