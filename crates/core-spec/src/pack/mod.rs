//! Brain Packs: signed, hash-listed bundles of steering files, specs, skills, a human-authored
//! knowledge index and adapter templates. See design section 7.
pub mod apply;
pub mod archive;
pub mod export;
pub mod install;
pub mod knowledge;
pub mod manifest;
pub mod sign;
pub mod skill;
pub mod verify;

pub use archive::{Limits, PackArchive, read_archive, write_archive};
pub use ed25519_dalek::SigningKey;
pub use manifest::{PackFile, PackManifest, PackSkillEntry, check_rel_path};
pub use sign::{FileKeyStore, KeyStore, MemoryKeyStore, fingerprint, sign_manifest};
pub use skill::{ParsedSkill, parse_skill};
pub use verify::{VerifiedPack, verify_archive};

/// Why a pack was refused. The daemon maps each variant to one HTTP status.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackError {
    /// 400: the pack or a request field is malformed.
    #[error("{0}")]
    Invalid(String),
    /// 400: `pack.toml` or `pack.sig` is missing.
    #[error("unsigned pack")]
    Unsigned,
    /// 400: the signature does not match the manifest and signer.
    #[error("bad signature")]
    BadSignature,
    /// 403: the signer is not trusted.
    #[error("untrusted signer {0}")]
    Untrusted(String),
    /// 413: the upload is over the size cap.
    #[error("pack too large")]
    TooLarge,
    /// 409
    #[error("{0}")]
    Conflict(String),
    /// 409 with the list of destinations that differ.
    #[error("files differ")]
    Differs(Vec<String>),
    /// 404
    #[error("{0}")]
    NotFound(String),
    /// 500
    #[error("{0}")]
    Internal(String),
}

impl From<std::io::Error> for PackError {
    fn from(e: std::io::Error) -> Self {
        Self::Internal(e.to_string())
    }
}

impl From<anvil_store::StoreError> for PackError {
    fn from(e: anvil_store::StoreError) -> Self {
        match e {
            anvil_store::StoreError::Conflict(m) => Self::Conflict(m),
            anvil_store::StoreError::NotFound(m) => Self::NotFound(m),
            other => Self::Internal(other.to_string()),
        }
    }
}

pub type PackResult<T> = Result<T, PackError>;
