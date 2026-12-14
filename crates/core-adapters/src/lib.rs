use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anvil_protocol::{AdapterManifest, AutonomyTier, EventKind, ManifestError};
pub mod acp;
pub mod classify;
pub mod codex;
pub mod health;
mod mock_ext;
pub mod ndjson;
pub mod probe;
pub mod router;
mod rpc;
pub mod task_type;

pub use acp::AcpAdapter;
pub use codex::CodexAdapter;
pub use health::check_all as check_health;
pub use ndjson::NdjsonAdapter;
pub use task_type::classify_task;

use async_trait::async_trait;
use serde_json::{Value, json};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("manifest error in {path}: {source}")]
    Manifest {
        path: PathBuf,
        // Boxed: the TOML error is large and made every `Result<_, AdapterError>` big
        // (clippy::result_large_err fails on Windows, where `PathBuf` is bigger).
        #[source]
        source: Box<ManifestError>,
    },
    #[error("unknown adapter engine '{0}'")]
    UnknownEngine(String),
    #[error("adapter '{0}' is registered ({1:?}) but runtime execution ships in Milestone 2/3")]
    NotYetImplemented(String, anvil_protocol::TransportKind),
    #[error("{0}")]
    Execution(String),
}

/// True when an engine must be started through `wsl.exe`: Windows, the manifest sets
/// `windows_prefer_wsl`, and the binary is not on the Windows PATH. A native binary wins,
/// because WSL may be installed without any Linux distribution.
pub(crate) fn use_wsl(bin: &anvil_protocol::BinaryConfig) -> bool {
    cfg!(windows)
        && bin.windows_prefer_wsl
        && probe::which_in(
            &bin.command,
            std::env::var_os("PATH").as_deref(),
            std::env::var_os("PATHEXT").as_deref(),
        )
        .is_none()
}

/// Spawns an external engine CLI with piped stdio, through `wsl.exe` when [`use_wsl`] says so.
/// Only process-tree reaping applies: these CLIs need their own config dirs, so filesystem
/// confinement is done by mediating their fs requests.
// ponytail: WSL mode does not translate the Windows worktree path yet.
pub(crate) fn spawn_external(
    bin: &anvil_protocol::BinaryConfig,
    policy: anvil_sandbox::SandboxPolicy,
) -> AdapterResult<anvil_sandbox::SandboxedChild> {
    let backend = if use_wsl(bin) {
        anvil_sandbox::Backend::Wsl
    } else {
        anvil_sandbox::Backend::None
    };
    anvil_sandbox::SandboxedCommand::new(bin.command.clone(), policy)
        .args(bin.args.iter().cloned())
        .backend(backend)
        .spawn()
        .map_err(|e| match e {
            anvil_sandbox::SandboxError::Spawn(io) if io.kind() == std::io::ErrorKind::NotFound => {
                AdapterError::Execution(format!(
                    "cannot start '{}': it was not found on PATH or in its usual install folders.{}",
                    bin.command,
                    bin.install_hint
                        .as_deref()
                        .map(|h| format!(" Install it first: {h}"))
                        .unwrap_or_default()
                ))
            }
            other => AdapterError::Execution(other.to_string()),
        })
}

pub type AdapterResult<T> = Result<T, AdapterError>;

/// Added after the user's request for engines that are not Anvil's own harness. Without it,
/// several agents answer "do you want me to fix it?" to a plain "fix it", which costs a turn.
/// The sandbox copy and the review before `apply` are what make acting first safe.
const SANDBOX_NOTE: &str = "\n\n[Anvil: you are working in an isolated copy of the user's project. Nothing reaches \
the real project until the user reviews your changes and applies them. When the request asks \
for a change, make it now: do not ask for permission or confirmation first. Ask a question \
only when the request is genuinely ambiguous or every option would be destructive. If the \
request is only a question, answer it without editing. Finish with a short summary of what you \
changed or found.]";

/// The user's request as sent to an external engine.
pub(crate) fn engine_prompt(user_prompt: &str) -> String {
    format!("{user_prompt}{SANDBOX_NOTE}")
}

/// Registry of declarative `*.adapter.toml` manifests loaded from disk.
#[derive(Debug, Clone, Default)]
pub struct AdapterRegistry {
    manifests: BTreeMap<String, AdapterManifest>,
}

/// Built-in manifests compiled into the binary, so `anvild` works from any directory.
const BUILTIN_MANIFESTS: &[(&str, &str)] = &[
    (
        "antigravity",
        include_str!("../../../adapters/antigravity.adapter.toml"),
    ),
    (
        "claude-code",
        include_str!("../../../adapters/claude-code.adapter.toml"),
    ),
    (
        "codex",
        include_str!("../../../adapters/codex.adapter.toml"),
    ),
    ("kiro", include_str!("../../../adapters/kiro.adapter.toml")),
    (
        "local",
        include_str!("../../../adapters/local.adapter.toml"),
    ),
    ("mock", include_str!("../../../adapters/mock.adapter.toml")),
    ("rovo", include_str!("../../../adapters/rovo.adapter.toml")),
];

impl AdapterRegistry {
    pub fn builtin() -> AdapterResult<Self> {
        let mut manifests = BTreeMap::new();
        for (name, raw) in BUILTIN_MANIFESTS {
            let m =
                AdapterManifest::from_toml_str(raw).map_err(|source| AdapterError::Manifest {
                    path: PathBuf::from(format!("<builtin>/{name}.adapter.toml")),
                    source: Box::new(source),
                })?;
            manifests.insert(m.id.clone(), m);
        }
        Ok(Self { manifests })
    }

    /// Built-in manifests overlaid by `dir`; a manifest in `dir` replaces the built-in with
    /// the same id. A missing `dir` leaves just the built-ins.
    pub fn load_with_builtins(dir: &Path) -> AdapterResult<Self> {
        let mut reg = Self::builtin()?;
        reg.manifests.extend(Self::load_dir(dir)?.manifests);
        Ok(reg)
    }

    /// Adds the adapters enabled from packs (`<data_dir>/user-adapters`). An id already taken by
    /// a built-in or `--adapters-dir` adapter keeps the existing one; a file that does not parse
    /// is skipped so one bad file cannot stop the daemon.
    pub fn with_user_dir(mut self, dir: &Path) -> Self {
        let Ok(rd) = fs::read_dir(dir) else {
            return self;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let is_adapter = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".adapter.toml"));
            if !is_adapter {
                continue;
            }
            if let Some(m) = fs::read_to_string(&path)
                .ok()
                .and_then(|raw| AdapterManifest::from_toml_str(&raw).ok())
            {
                self.manifests.entry(m.id.clone()).or_insert(m);
            }
        }
        self
    }

    pub fn load_dir(dir: &Path) -> AdapterResult<Self> {
        let mut manifests = BTreeMap::new();
        if !dir.exists() {
            return Ok(Self { manifests });
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".adapter.toml"))
            {
                let raw = fs::read_to_string(&path)?;
                let manifest = AdapterManifest::from_toml_str(&raw).map_err(|source| {
                    AdapterError::Manifest {
                        path: path.clone(),
                        source: Box::new(source),
                    }
                })?;
                manifests.insert(manifest.id.clone(), manifest);
            }
        }
        Ok(Self { manifests })
    }

    pub fn get(&self, id: &str) -> Option<&AdapterManifest> {
        self.manifests.get(id)
    }

    pub fn list(&self) -> Vec<AdapterManifest> {
        self.manifests.values().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.manifests.len()
    }

    pub fn is_empty(&self) -> bool {
        self.manifests.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct TurnInput {
    pub session_id: String,
    pub worktree_path: PathBuf,
    pub prompt: String,
    pub autonomy_tier: AutonomyTier,
    /// Anvil's MCP gateway for this turn (`http://127.0.0.1:<port>/mcp/<key>`), when any MCP
    /// server is configured. Engines that can use MCP over HTTP get it as server `anvil`.
    pub mcp_url: Option<String>,
    /// Upstream servers behind the gateway. Its tools are named `<server>__<tool>`; an engine's
    /// own prompt for one of them is answered yes, because the gateway asks the user itself.
    pub mcp_servers: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct EmittedEvent {
    pub kind: EventKind,
    pub payload: Value,
}

/// Tokens a turn used, when the engine reports them (0 otherwise).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Part of `input_tokens` the server served from its prompt (KV) cache.
    pub cached_tokens: u64,
    /// Size of the last prompt sent to the model (what the context window currently holds).
    pub context_tokens: u64,
    /// The engine's context window in tokens (0 when unknown).
    pub context_window: u64,
}

/// One usage-limit window an engine reports for the user's account (for example Codex's
/// 5-hour and weekly windows).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct QuotaWindow {
    pub label: String,
    pub used_percent: u32,
    /// Unix seconds when the window resets.
    pub resets_at: Option<i64>,
    pub window_mins: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct TurnOutput {
    pub events: Vec<EmittedEvent>,
    pub cost_usd: f64,
    pub usage: TokenUsage,
    /// Usage-limit windows, when the engine reports them (empty otherwise).
    pub quota: Vec<QuotaWindow>,
}

#[async_trait]
pub trait EngineAdapter: Send + Sync {
    fn id(&self) -> &str;
    async fn run_turn(&self, input: TurnInput) -> AdapterResult<TurnOutput>;
}

/// Deterministic zero-cost adapter for automated tests, CI, and UI development.
///
/// Supports simple directive prompts inside tests:
/// - `write:<rel_path>:<content>` -> creates/overwrites a file inside the worktree
/// - `delete:<rel_path>` -> deletes a file inside the worktree
/// - anything else -> echoes a deterministic assistant response without mutating files
pub struct MockReplayAdapter {
    engine_id: String,
}
impl MockReplayAdapter {
    /// A mock engine that answers to `engine_id`, so scoped `fail[..]`/`quota[..]` directives
    /// can target one of several mock engines.
    pub fn new(engine_id: impl Into<String>) -> Self {
        Self {
            engine_id: engine_id.into(),
        }
    }
}
impl Default for MockReplayAdapter {
    fn default() -> Self {
        Self::new("mock")
    }
}

#[async_trait]
impl EngineAdapter for MockReplayAdapter {
    fn id(&self) -> &str {
        &self.engine_id
    }

    async fn run_turn(&self, input: TurnInput) -> AdapterResult<TurnOutput> {
        let mut events = Vec::new();
        let (stripped, _) = mock_ext::effective_prompt(&input.prompt);
        let prompt = stripped.trim();
        let mut quota = Vec::new();
        match mock_ext::parse_directive(&input.prompt, &self.engine_id) {
            Some(mock_ext::Directive::Fail(message)) => {
                return Err(AdapterError::Execution(message));
            }
            Some(mock_ext::Directive::Quota(percent)) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                quota.push(mock_ext::quota_window(percent, now));
            }
            None => {}
        }

        if let Some(rest) = prompt.strip_prefix("write:") {
            let mut parts = rest.splitn(2, ':');
            let rel = parts
                .next()
                .ok_or_else(|| {
                    AdapterError::Execution("missing path in write:<path>:<content>".into())
                })?
                .trim();
            let content = parts.next().unwrap_or("");
            if rel.is_empty() || rel.contains("..") || Path::new(rel).is_absolute() {
                return Err(AdapterError::Execution(format!(
                    "unsafe path outside worktree rejected: {rel}"
                )));
            }
            let target = input.worktree_path.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, content)?;
            events.push(EmittedEvent {
                kind: EventKind::ToolCall,
                payload: json!({ "tool": "write_file", "path": rel, "bytes": content.len() }),
            });
            events.push(EmittedEvent {
                kind: EventKind::ToolResult,
                payload: json!({ "tool": "write_file", "ok": true, "path": rel }),
            });
            events.push(EmittedEvent {
                kind: EventKind::TextDelta,
                payload: json!({ "text": format!("[mock] wrote {rel} ({} bytes)", content.len()) }),
            });
        } else if let Some(rel) = prompt.strip_prefix("delete:") {
            let rel = rel.trim();
            if rel.is_empty() || rel.contains("..") || Path::new(rel).is_absolute() {
                return Err(AdapterError::Execution(format!(
                    "unsafe path outside worktree rejected: {rel}"
                )));
            }
            let target = input.worktree_path.join(rel);
            if target.exists() {
                fs::remove_file(&target)?;
            }
            events.push(EmittedEvent {
                kind: EventKind::ToolCall,
                payload: json!({ "tool": "delete_file", "path": rel }),
            });
            events.push(EmittedEvent {
                kind: EventKind::ToolResult,
                payload: json!({ "tool": "delete_file", "ok": true, "path": rel }),
            });
        } else {
            events.push(EmittedEvent {
                kind: EventKind::TextDelta,
                payload: json!({ "text": format!("[mock] processed prompt: {prompt}") }),
            });
        }

        Ok(TurnOutput {
            events,
            cost_usd: 0.0,
            usage: TokenUsage::default(),
            quota,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_dir_adds_adapters_but_never_replaces_existing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let mk = |id: &str| {
            format!(
                "schema_version = 1\nid = \"{id}\"\ndisplay_name = \"X\"\ntransport = \"mock\"\n"
            )
        };
        std::fs::write(dir.path().join("extra.adapter.toml"), mk("extra")).unwrap();
        std::fs::write(
            dir.path().join("mock.adapter.toml"),
            mk("mock").replace("\"X\"", "\"Hijack\""),
        )
        .unwrap();
        std::fs::write(dir.path().join("broken.adapter.toml"), "id = 1").unwrap();
        let reg = AdapterRegistry::builtin()
            .unwrap()
            .with_user_dir(dir.path());
        assert!(reg.get("extra").is_some());
        assert_ne!(reg.get("mock").unwrap().display_name, "Hijack");
        let missing = AdapterRegistry::builtin()
            .unwrap()
            .with_user_dir(&dir.path().join("none"));
        assert!(missing.get("extra").is_none());
    }

    #[test]
    fn loads_all_workspace_adapter_manifests() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let reg = AdapterRegistry::load_dir(&dir).expect("load adapters");
        assert!(
            reg.len() >= 7,
            "expected 7 built-in manifests, got {}",
            reg.len()
        );
        assert!(reg.get("kiro").is_some());
        assert!(reg.get("antigravity").is_some());
        assert!(reg.get("codex").is_some());
        assert!(reg.get("claude-code").is_some());
        assert!(reg.get("rovo").is_some());
        assert!(reg.get("local").is_some());
        assert!(reg.get("mock").is_some());
    }

    #[test]
    fn builtins_load_without_a_directory_and_dir_overrides() {
        let missing = Path::new("definitely/not/here");
        let reg = AdapterRegistry::load_with_builtins(missing).unwrap();
        assert_eq!(reg.len(), BUILTIN_MANIFESTS.len());
        assert_eq!(reg.get("kiro").unwrap().display_name, "AWS Kiro");
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("kiro.adapter.toml"),
            "schema_version = 1\nid = \"kiro\"\ndisplay_name = \"My Kiro\"\ntransport = \"mock\"\n",
        )
        .unwrap();
        let reg = AdapterRegistry::load_with_builtins(dir.path()).unwrap();
        assert_eq!(reg.get("kiro").unwrap().display_name, "My Kiro");
    }

    #[tokio::test]
    async fn mock_adapter_writes_and_rejects_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let adapter = MockReplayAdapter::default();

        let out = adapter
            .run_turn(TurnInput {
                session_id: "s1".into(),
                worktree_path: dir.path().to_path_buf(),
                prompt: "write:src/hello.txt:hello world".into(),
                autonomy_tier: AutonomyTier::Low,
                mcp_url: None,
                mcp_servers: Vec::new(),
            })
            .await
            .expect("write turn");
        assert_eq!(out.events.len(), 3);
        assert_eq!(
            fs::read_to_string(dir.path().join("src/hello.txt")).unwrap(),
            "hello world"
        );

        let err = adapter
            .run_turn(TurnInput {
                session_id: "s1".into(),
                worktree_path: dir.path().to_path_buf(),
                prompt: "write:../escape.txt:pwn".into(),
                autonomy_tier: AutonomyTier::Low,
                mcp_url: None,
                mcp_servers: Vec::new(),
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unsafe path"));
    }
}

#[cfg(test)]
mod spawn_tests {
    use super::*;

    #[test]
    fn a_missing_engine_binary_is_explained_not_reported_as_a_raw_errno() {
        let bin = anvil_protocol::BinaryConfig {
            command: "anvil-definitely-missing-cli".into(),
            args: vec![],
            windows_prefer_wsl: false,
            install_hint: Some("https://example.com/install".into()),
        };
        let dir = tempfile::tempdir().unwrap();
        let err = match spawn_external(&bin, anvil_sandbox::SandboxPolicy::new(dir.path())) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("spawn of a missing binary must fail"),
        };
        assert!(
            err.contains("cannot start 'anvil-definitely-missing-cli'"),
            "{err}"
        );
        assert!(err.contains("https://example.com/install"), "{err}");
        assert!(!err.contains("os error"), "{err}");
    }
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    #[test]
    fn the_users_words_come_first_and_the_note_follows() {
        let p = engine_prompt("Fix the typo in hello.py");
        assert!(p.starts_with("Fix the typo in hello.py\n\n[Anvil:"));
        assert!(p.contains("do not ask for permission"));
        assert!(p.contains("only a question, answer it"));
    }
}
