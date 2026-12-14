//! Wire types for Brain Packs (`.anvilpack`).
use serde::{Deserialize, Serialize};

/// One enabled skill as the local harness prompt shows it: the name and a one-line description.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
}

/// An installed pack as listed by `GET /v1/packs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackInfo {
    pub name: String,
    pub version: String,
    pub description: String,
    pub signer_fingerprint: String,
    pub installed_at: i64,
    pub skills: Vec<PackSkillState>,
    /// Adapter template ids stored in the pack (inactive until enabled).
    pub adapters: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackSkillState {
    pub name: String,
    pub description: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKeyInfo {
    pub fingerprint: String,
    pub label: String,
    pub added_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddTrustRequest {
    /// `ed25519:<base64 32-byte public key>`.
    pub public_key: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportPackRequest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Any of `agents`, `steering`, `specs`, `skills`, `knowledge`, `adapters`.
    pub include: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignerStatus {
    pub fingerprint: String,
    pub trusted: bool,
}

/// `POST /v1/packs/inspect`: the verified manifest summary. Nothing is installed or trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectResponse {
    pub name: String,
    pub version: String,
    pub description: String,
    pub signer: SignerStatus,
    pub files: Vec<String>,
    pub skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToggleSkillRequest {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyPackRequest {
    pub project_id: String,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyPackResponse {
    /// Project-relative paths written.
    pub written: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnableAdapterResponse {
    pub adapter_id: String,
    /// True when the file was copied to `<data_dir>/user-adapters`.
    pub enabled: bool,
    /// The binary the adapter would run, for the user to read before it is loaded.
    pub command: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeygenResponse {
    pub fingerprint: String,
    pub public_key: String,
}

/// `POST /v1/packs/import`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallResponse {
    pub name: String,
    pub version: String,
    pub signer_fingerprint: String,
    /// The signer was added to the trust list by this import (`--trust`).
    pub newly_trusted: bool,
}

/// `POST /v1/packs/{name}/{version}/adapters/{id}/enable`. Nothing is copied unless `confirm`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnableAdapterRequest {
    #[serde(default)]
    pub confirm: bool,
}
