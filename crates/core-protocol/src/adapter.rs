use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("failed to parse adapter manifest TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("unsupported schema_version {0}; expected 1")]
    UnsupportedSchema(u32),
    #[error("adapter id must be lowercase alphanumeric with hyphens, got '{0}'")]
    InvalidId(String),
    #[error("external transport '{0:?}' requires a [binary] section")]
    MissingBinary(TransportKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    NativeRpc,
    AcpStdio,
    NdjsonStdio,
    HttpSse,
    BuiltinLocal,
    Mock,
}

impl TransportKind {
    pub fn requires_binary(self) -> bool {
        matches!(
            self,
            Self::NativeRpc | Self::AcpStdio | Self::NdjsonStdio | Self::HttpSse
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterManifest {
    pub schema_version: u32,
    pub id: String,
    pub display_name: String,
    /// Account vendor (`aws`, `google`, ...); defaults to `id`. Failover never crosses to the same vendor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    pub transport: TransportKind,
    #[serde(default)]
    pub binary: Option<BinaryConfig>,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub capabilities: AdapterCapabilities,
    #[serde(default)]
    pub healthcheck: Option<HealthcheckConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamConfig>,
}

/// Optional `[team]` table. Unknown keys are rejected so a typo in a quota pattern list is not silent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamConfig {
    /// Extra regexes that mark an error message as an exhausted quota for this engine.
    #[serde(default)]
    pub quota_patterns: Vec<String>,
    /// `local` marks a non-builtin engine as local (offline mock engines, a self-hosted wrapper).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locality: Option<Locality>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Locality {
    Local,
    Cloud,
}

impl AdapterManifest {
    /// The one locality test: `builtin_local` transport, or `[team] locality = "local"`.
    pub fn is_local(&self) -> bool {
        self.transport == TransportKind::BuiltinLocal
            || self.team.as_ref().and_then(|t| t.locality) == Some(Locality::Local)
    }

    /// The account vendor, or the engine id when the manifest names none.
    pub fn vendor(&self) -> &str {
        self.vendor.as_deref().unwrap_or(&self.id)
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, ManifestError> {
        let manifest: Self = toml::from_str(raw)?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.schema_version != 1 {
            return Err(ManifestError::UnsupportedSchema(self.schema_version));
        }
        if self.id.is_empty()
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(ManifestError::InvalidId(self.id.clone()));
        }
        if self.transport.requires_binary() && self.binary.is_none() {
            return Err(ManifestError::MissingBinary(self.transport));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinaryConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub windows_prefer_wsl: bool,
    #[serde(default)]
    pub install_hint: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthConfig {
    #[serde(default = "default_auth_mode")]
    pub mode: String,
    #[serde(default)]
    pub env_keys: Vec<String>,
}

fn default_auth_mode() -> String {
    "none".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AdapterCapabilities {
    #[serde(default)]
    pub supports_acp_fs: bool,
    #[serde(default)]
    pub supports_acp_terminal: bool,
    #[serde(default)]
    pub supports_mcp_injection: bool,
    #[serde(default)]
    pub supports_native_fork: bool,
    #[serde(default)]
    pub supports_steering: bool,
    #[serde(default)]
    pub native_spec_format: Option<String>,
    /// The engine accepts image input (used by the router and by deputy choice).
    #[serde(default)]
    pub multimodal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthcheckConfig {
    pub command: Vec<String>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_timeout_ms() -> u64 {
    3000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_local_follows_transport_or_team_locality() {
        let base = |extra: &str| {
            format!(
                "schema_version = 1\nid = \"m\"\ndisplay_name = \"M\"\ntransport = \"mock\"\n{extra}"
            )
        };
        let m = AdapterManifest::from_toml_str(&base("")).unwrap();
        assert!(!m.is_local());
        let m = AdapterManifest::from_toml_str(&base("[team]\nlocality = \"local\"\n")).unwrap();
        assert!(m.is_local());
        let m = AdapterManifest::from_toml_str(&base("[team]\nlocality = \"cloud\"\n")).unwrap();
        assert!(!m.is_local());
        let mut b = m.clone();
        b.transport = TransportKind::BuiltinLocal;
        assert!(b.is_local());
        assert!(AdapterManifest::from_toml_str(&base("[team]\nlocalty = \"local\"\n")).is_err());
    }

    #[test]
    fn parses_kiro_manifest() {
        let raw = r#"
schema_version = 1
id = "kiro"
display_name = "AWS Kiro"
transport = "acp_stdio"

[binary]
command = "kiro-cli"
args = ["acp", "--agent-engine=v3"]
windows_prefer_wsl = true

[capabilities]
supports_acp_fs = true
native_spec_format = "kiro_ears"
"#;
        let m = AdapterManifest::from_toml_str(raw).expect("valid manifest");
        assert_eq!(m.id, "kiro");
        assert_eq!(m.transport, TransportKind::AcpStdio);
        assert!(m.binary.unwrap().windows_prefer_wsl);
        assert_eq!(
            m.capabilities.native_spec_format.as_deref(),
            Some("kiro_ears")
        );
    }

    #[test]
    fn rejects_external_transport_without_binary() {
        let raw = r#"
schema_version = 1
id = "broken"
display_name = "Broken"
transport = "acp_stdio"
"#;
        let err = AdapterManifest::from_toml_str(raw).unwrap_err();
        assert!(matches!(
            err,
            ManifestError::MissingBinary(TransportKind::AcpStdio)
        ));
    }

    #[test]
    fn parses_rovo_http_sse_manifest() {
        let raw = r#"
schema_version = 1
id = "rovo"
display_name = "Atlassian Rovo Dev (Jira)"
transport = "http_sse"

[binary]
command = "acli"
args = ["rovodev", "serve"]
windows_prefer_wsl = false

[auth]
mode = "native_cli_or_env"
env_keys = ["ATLASSIAN_API_TOKEN", "ATLASSIAN_EMAIL"]

[capabilities]
supports_mcp_injection = true
supports_steering = true
"#;
        let m = AdapterManifest::from_toml_str(raw).expect("valid rovo manifest");
        assert_eq!(m.id, "rovo");
        assert_eq!(m.transport, TransportKind::HttpSse);
        assert!(m.capabilities.supports_mcp_injection);
        assert!(m.capabilities.supports_steering);
    }
    #[test]
    fn vendor_defaults_to_id_and_team_table_is_optional() {
        let raw = "schema_version = 1\nid = \"mock\"\ndisplay_name = \"M\"\ntransport = \"mock\"\n";
        let m = AdapterManifest::from_toml_str(raw).unwrap();
        assert_eq!(m.vendor(), "mock");
        assert!(m.team.is_none());
        assert!(!m.capabilities.multimodal);
        let with = format!("{raw}vendor = \"acme\"\n");
        assert_eq!(
            AdapterManifest::from_toml_str(&with).unwrap().vendor(),
            "acme"
        );
    }
    #[test]
    fn unknown_top_level_key_is_ignored_but_unknown_team_key_is_rejected() {
        let base =
            "schema_version = 1\nid = \"mock\"\ndisplay_name = \"M\"\ntransport = \"mock\"\n";
        assert!(AdapterManifest::from_toml_str(&format!("{base}future_key = 1\n")).is_ok());
        let ok = format!("{base}[team]\nquota_patterns = [\"out of credits\"]\n");
        let m = AdapterManifest::from_toml_str(&ok).unwrap();
        assert_eq!(
            m.team.unwrap().quota_patterns,
            vec!["out of credits".to_string()]
        );
        let bad = format!("{base}[team]\nquota_pattern = [\"x\"]\n");
        assert!(AdapterManifest::from_toml_str(&bad).is_err());
    }
    #[test]
    fn every_shipped_manifest_validates_with_expected_vendor() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let mut seen = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if !path.to_string_lossy().ends_with(".adapter.toml") {
                continue;
            }
            let m = AdapterManifest::from_toml_str(&std::fs::read_to_string(&path).unwrap())
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let expected = match m.id.as_str() {
                "kiro" => "aws",
                "antigravity" => "google",
                "codex" => "openai",
                "claude-code" => "anthropic",
                "local" => "local",
                other => other,
            };
            assert_eq!(m.vendor(), expected, "{}", m.id);
            assert_eq!(
                m.capabilities.multimodal,
                matches!(m.id.as_str(), "claude-code" | "antigravity"),
                "{}",
                m.id
            );
            seen += 1;
        }
        assert!(seen >= 6);
    }
}
