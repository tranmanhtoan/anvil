use std::path::Path;
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use thiserror::Error;
use tokio::process::Command;

pub const MAX_REENTRANCY_DEPTH: u32 = 3;
const DEFAULT_TIMEOUT_MS: u64 = 10_000;
const MAX_TIMEOUT_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Trigger {
    PreToolUse,
    PostToolUse,
    PostFileSave,
    PreTaskExec,
    PostTaskExec,
    AgentStop,
}

impl Trigger {
    fn is_pre(self) -> bool {
        matches!(self, Self::PreToolUse | Self::PreTaskExec)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Hook {
    #[serde(default)]
    pub name: String,
    #[serde(alias = "event")]
    pub trigger: Trigger,
    /// Regex matched against the tool name / file path. Absent means match all.
    #[serde(default)]
    pub matcher: Option<String>,
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Error)]
pub enum HookError {
    #[error("hook re-entrancy depth {0} exceeds the cap of {MAX_REENTRANCY_DEPTH}")]
    ReentrancyExceeded(u32),
    #[error("invalid hook config {0}: {1}")]
    Config(String, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookOutcome {
    /// All hooks passed; `context` holds stdout of exit-0 hooks for tail injection.
    Continue { context: Vec<String> },
    /// A hook exited 2 (or timed out on a `Pre*` trigger): the action must not run.
    Block { hook: String, reason: String },
}

#[derive(Default)]
pub struct HookBus {
    hooks: Vec<(Hook, Option<Regex>)>,
}

#[derive(Deserialize)]
struct TomlHooks {
    #[serde(default)]
    hook: Vec<Hook>,
}

impl HookBus {
    pub fn new(hooks: Vec<Hook>) -> Result<Self, HookError> {
        let mut out = Vec::with_capacity(hooks.len());
        for h in hooks {
            let re = match &h.matcher {
                Some(m) => Some(
                    Regex::new(m).map_err(|e| HookError::Config(h.name.clone(), e.to_string()))?,
                ),
                None => None,
            };
            out.push((h, re));
        }
        Ok(Self { hooks: out })
    }

    /// Loads `<root>/.kiro/hooks/*.json` (one hook object or an array per file) and
    /// `<root>/.anvil/hooks.toml` (`[[hook]]` tables). Missing files are fine.
    pub fn load(root: &Path) -> Result<Self, HookError> {
        let mut hooks = Vec::new();
        let cfg = |p: &Path, e: String| HookError::Config(p.display().to_string(), e);
        if let Ok(rd) = std::fs::read_dir(root.join(".kiro/hooks")) {
            let mut paths: Vec<_> = rd.flatten().map(|e| e.path()).collect();
            paths.sort();
            for p in paths
                .iter()
                .filter(|p| p.extension().is_some_and(|e| e == "json"))
            {
                let text = std::fs::read_to_string(p).map_err(|e| cfg(p, e.to_string()))?;
                let v: serde_json::Value =
                    serde_json::from_str(&text).map_err(|e| cfg(p, e.to_string()))?;
                let items = match v {
                    serde_json::Value::Array(a) => a,
                    other => vec![other],
                };
                for item in items {
                    let mut h: Hook =
                        serde_json::from_value(item).map_err(|e| cfg(p, e.to_string()))?;
                    if h.name.is_empty() {
                        h.name = p.file_stem().unwrap_or_default().to_string_lossy().into();
                    }
                    hooks.push(h);
                }
            }
        }
        let toml_path = root.join(".anvil/hooks.toml");
        if let Ok(text) = std::fs::read_to_string(&toml_path) {
            let parsed: TomlHooks =
                toml::from_str(&text).map_err(|e| cfg(&toml_path, e.to_string()))?;
            hooks.extend(parsed.hook);
        }
        Self::new(hooks)
    }

    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// Runs every matching hook in order. `depth` is how many hook levels deep the caller
    /// already is; it is exported to children as `ANVIL_HOOK_DEPTH` so nested `anvil` calls
    /// can pass it back in.
    pub async fn run(
        &self,
        trigger: Trigger,
        subject: &str,
        cwd: &Path,
        depth: u32,
    ) -> Result<HookOutcome, HookError> {
        if depth >= MAX_REENTRANCY_DEPTH {
            return Err(HookError::ReentrancyExceeded(depth));
        }
        let mut context = Vec::new();
        for (hook, re) in &self.hooks {
            if hook.trigger != trigger || re.as_ref().is_some_and(|r| !r.is_match(subject)) {
                continue;
            }
            let res = run_one(hook, trigger, subject, cwd, depth).await;
            match res {
                Exit::Done {
                    code: 0, stdout, ..
                } => {
                    if !stdout.trim().is_empty() {
                        context.push(stdout.trim_end().to_string());
                    }
                }
                Exit::Done {
                    code: 2, stderr, ..
                } => {
                    return Ok(HookOutcome::Block {
                        hook: hook.name.clone(),
                        reason: stderr.trim_end().to_string(),
                    });
                }
                // ponytail: other non-zero exits are non-blocking, as with exit 1 in most hook systems.
                Exit::Done { .. } => {}
                Exit::Failed(reason) if trigger.is_pre() => {
                    return Ok(HookOutcome::Block {
                        hook: hook.name.clone(),
                        reason,
                    });
                }
                Exit::Failed(_) => {}
            }
        }
        Ok(HookOutcome::Continue { context })
    }
}

enum Exit {
    Done {
        code: i32,
        stdout: String,
        stderr: String,
    },
    /// Spawn failure or timeout.
    Failed(String),
}

async fn run_one(hook: &Hook, trigger: Trigger, subject: &str, cwd: &Path, depth: u32) -> Exit {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(&hook.command);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(&hook.command);
        c
    };
    cmd.current_dir(cwd)
        .env("ANVIL_HOOK_TRIGGER", format!("{trigger:?}"))
        .env("ANVIL_HOOK_SUBJECT", subject)
        .env("ANVIL_HOOK_DEPTH", (depth + 1).to_string())
        .kill_on_drop(true);
    let ms = hook
        .timeout_ms
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .min(MAX_TIMEOUT_MS);
    match tokio::time::timeout(Duration::from_millis(ms), cmd.output()).await {
        Err(_) => Exit::Failed(format!("hook '{}' timed out after {ms}ms", hook.name)),
        Ok(Err(e)) => Exit::Failed(format!("hook '{}' failed to start: {e}", hook.name)),
        Ok(Ok(o)) => Exit::Done {
            // Killed by signal => no code; treat as non-blocking failure code.
            code: o.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(trigger: Trigger, matcher: Option<&str>, command: &str) -> Hook {
        Hook {
            name: "t".into(),
            trigger,
            matcher: matcher.map(Into::into),
            command: command.into(),
            timeout_ms: Some(2_000),
        }
    }

    #[cfg(windows)]
    const BLOCK: &str = "echo nope 1>&2 & exit 2";
    #[cfg(not(windows))]
    const BLOCK: &str = "echo nope 1>&2; exit 2";
    #[cfg(windows)]
    const SLEEP: &str = "ping -n 6 127.0.0.1 >nul";
    #[cfg(not(windows))]
    const SLEEP: &str = "sleep 5";

    async fn run(
        hooks: Vec<Hook>,
        trigger: Trigger,
        subject: &str,
        depth: u32,
    ) -> Result<HookOutcome, HookError> {
        HookBus::new(hooks)
            .unwrap()
            .run(trigger, subject, Path::new("."), depth)
            .await
    }

    #[tokio::test]
    async fn exit_2_blocks_with_stderr() {
        let out = run(
            vec![hook(Trigger::PreToolUse, Some("^write_file$"), BLOCK)],
            Trigger::PreToolUse,
            "write_file",
            0,
        )
        .await
        .unwrap();
        assert_eq!(
            out,
            HookOutcome::Block {
                hook: "t".into(),
                reason: "nope".into()
            }
        );
    }

    #[tokio::test]
    async fn exit_0_injects_stdout_and_matcher_filters() {
        let hooks = vec![
            hook(Trigger::PreToolUse, Some("^write_file$"), "echo lint-ok"),
            hook(Trigger::PreToolUse, Some("^read_file$"), BLOCK),
        ];
        let out = run(hooks, Trigger::PreToolUse, "write_file", 0)
            .await
            .unwrap();
        assert_eq!(
            out,
            HookOutcome::Continue {
                context: vec!["lint-ok".into()]
            }
        );
    }

    #[tokio::test]
    async fn reentrancy_cap_at_depth_3() {
        let h = || vec![hook(Trigger::PostToolUse, None, "echo hi")];
        assert!(run(h(), Trigger::PostToolUse, "x", 2).await.is_ok());
        assert!(matches!(
            run(h(), Trigger::PostToolUse, "x", 3).await,
            Err(HookError::ReentrancyExceeded(3))
        ));
    }

    #[tokio::test]
    async fn pre_hook_timeout_fails_closed() {
        let mut h = hook(Trigger::PreToolUse, None, SLEEP);
        h.timeout_ms = Some(200);
        let out = run(vec![h], Trigger::PreToolUse, "x", 0).await.unwrap();
        assert!(matches!(out, HookOutcome::Block { .. }));
    }

    #[test]
    fn loads_kiro_json_and_anvil_toml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".kiro/hooks")).unwrap();
        std::fs::create_dir_all(dir.path().join(".anvil")).unwrap();
        std::fs::write(
            dir.path().join(".kiro/hooks/guard.json"),
            r#"{"event":"PreToolUse","matcher":"shell","command":"exit 2"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join(".anvil/hooks.toml"),
            "[[hook]]\nname=\"fmt\"\ntrigger=\"PostFileSave\"\ncommand=\"echo fmt\"\n",
        )
        .unwrap();
        let bus = HookBus::load(dir.path()).unwrap();
        assert_eq!(bus.len(), 2);
        assert_eq!(bus.hooks[0].0.name, "guard");
    }
}
