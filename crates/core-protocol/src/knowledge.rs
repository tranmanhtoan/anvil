//! Wire types for the knowledge audit: index runs, per-chunk outcomes, reports and search hits.
use serde::{Deserialize, Serialize};

/// Who wrote a chunk, as far as the evidence shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    Human,
    Ai,
}

impl Provenance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Ai => "ai",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "human" => Some(Self::Human),
            "ai" => Some(Self::Ai),
            _ => None,
        }
    }
}

/// Which evidence produced a chunk's label (`None` when there was no evidence at all).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    Ledger,
    Git,
    Mixed,
    None,
}

impl Basis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ledger => "ledger",
            Self::Git => "git",
            Self::Mixed => "mixed",
            Self::None => "none",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ledger" => Some(Self::Ledger),
            "git" => Some(Self::Git),
            "mixed" => Some(Self::Mixed),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// What happened to a chunk; every chunk has exactly one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkOutcome {
    Kept,
    Duplicate,
    TooShort,
    DataFile,
    SecretRemoved,
    AiExcluded,
}

impl ChunkOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kept => "kept",
            Self::Duplicate => "duplicate",
            Self::TooShort => "too_short",
            Self::DataFile => "data_file",
            Self::SecretRemoved => "secret_removed",
            Self::AiExcluded => "ai_excluded",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "kept" => Some(Self::Kept),
            "duplicate" => Some(Self::Duplicate),
            "too_short" => Some(Self::TooShort),
            "data_file" => Some(Self::DataFile),
            "secret_removed" => Some(Self::SecretRemoved),
            "ai_excluded" => Some(Self::AiExcluded),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Done,
    Failed,
}

impl RunState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// One chunk as produced by an index run. `text` is set only for `kept` chunks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkRecord {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub content_hash: String,
    pub provenance: Provenance,
    pub basis: Basis,
    pub outcome: ChunkOutcome,
    pub text: Option<String>,
}

/// Number of non-secret chunks per evidence basis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasisCounts {
    pub ledger: u64,
    pub git: u64,
    pub mixed: u64,
    pub none: u64,
}

/// The numbers of an audit report. `chunks_total` equals the sum of the six outcome counters;
/// `human_total + ai_authored_total = chunks_total - secret_removed`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditCounts {
    pub chunks_total: u64,
    pub kept: u64,
    pub duplicates_removed: u64,
    pub too_short_removed: u64,
    pub data_file_removed: u64,
    pub secret_removed: u64,
    pub ai_authored_excluded: u64,
    pub ai_authored_total: u64,
    pub human_total: u64,
    pub basis: BasisCounts,
}

pub const DEFAULT_MIN_CHUNK_CHARS: u32 = 80;
pub const DEFAULT_MAX_CHUNK_CHARS: u32 = 1_500;

/// The settings an index run used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexParams {
    pub include_ai: bool,
    pub min_chunk_chars: u32,
    pub max_chunk_chars: u32,
}

impl Default for IndexParams {
    fn default() -> Self {
        Self {
            include_ai: false,
            min_chunk_chars: DEFAULT_MIN_CHUNK_CHARS,
            max_chunk_chars: DEFAULT_MAX_CHUNK_CHARS,
        }
    }
}

/// `POST /v1/projects/{id}/knowledge/index` body; absent fields take the defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_ai: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_chunk_chars: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chunk_chars: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexAccepted {
    pub run_id: String,
}

/// One index run with its numbers (all zero until the run is `done`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditReport {
    pub run_id: String,
    pub state: RunState,
    pub error: Option<String>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub head_commit: Option<String>,
    pub git_available: bool,
    pub files_scanned: u64,
    pub files_skipped: u64,
    #[serde(flatten)]
    pub counts: AuditCounts,
    pub params: IndexParams,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub provenance: Provenance,
    pub score: f64,
    pub snippet: String,
}
