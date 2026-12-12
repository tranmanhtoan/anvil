//! Prompt assembly for KV-cache stability.
//!
//! Local runtimes reuse the cached prefix of the previous request. So the system prompt, the
//! tool schemas (sorted by name) and the repo map (keyed by commit) never change inside a wave,
//! the history only grows at the end, and everything that changes goes into the tail user
//! message: `git status`, hook notes, the task text.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anvil_context::{RepoMapOptions, TrimOptions, build_repo_map, trim_output};

use crate::wire::ToolSpec;

/// Static on purpose: no dates, paths, usernames or model names.
const SYSTEM_PROMPT: &str = "\
You are a coding agent working inside an isolated copy of the user's project. Your tools read, \
search and edit files and run shell commands in the project root.

Rules:
- Read a file before you edit it. Lines are shown as `<line>#<hash>| <code>`. Edit existing files \
with hashline_edit using those anchors; use write_file only for new files.
- If hashline_edit reports a stale anchor, the file changed: use the fresh lines it returns.
- Prefer small, focused changes. Run the project's tests or build after changing code when a \
command for that exists.
- A tool result that starts with `Denied` is final for that action. Pick another approach.
- Always act through tool calls. When the task is complete, or you cannot continue, call \
finish_task with a short summary. Do not answer with a plan alone.";

/// Everything in a request that must stay byte-identical for the length of a wave.
#[derive(Debug, Clone)]
pub struct StablePrefix {
    pub system: String,
    pub tools: Vec<ToolSpec>,
}

impl StablePrefix {
    pub fn new(repo_map: &str, tools: Vec<ToolSpec>) -> Self {
        let system = if repo_map.trim().is_empty() {
            SYSTEM_PROMPT.to_string()
        } else {
            format!(
                "{SYSTEM_PROMPT}\n\n# Repository map (most important files first)\n{}",
                repo_map.trim_end()
            )
        };
        Self { system, tools }
    }
}

/// The first user message of a turn: the task, then the state that changes between turns.
pub fn tail_message(task: &str, git_status: &str) -> String {
    let status = if git_status.trim().is_empty() {
        "(clean)"
    } else {
        git_status.trim_end()
    };
    format!("{task}\n\n[current `git status --short`]\n{status}")
}

async fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = tokio::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .await
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub async fn git_status(dir: &Path) -> String {
    let raw = git(dir, &["status", "--short"]).await.unwrap_or_default();
    trim_output(
        &raw,
        &TrimOptions {
            max_lines: 40,
            max_line_chars: 200,
        },
    )
    .text
}

/// Repo maps keyed by `(worktree, HEAD commit)`. The agent's edits are uncommitted, so the key
/// and therefore the map stay constant while a wave runs.
#[derive(Default)]
pub struct MapCache {
    maps: Mutex<HashMap<(PathBuf, String), Arc<str>>>,
}

impl MapCache {
    pub async fn get(&self, worktree: &Path) -> Arc<str> {
        let head = git(worktree, &["rev-parse", "HEAD"])
            .await
            .unwrap_or_default()
            .trim()
            .to_string();
        let key = (worktree.to_path_buf(), head);
        if let Some(hit) = self.maps.lock().expect("map cache").get(&key) {
            return hit.clone();
        }
        let root = worktree.to_path_buf();
        let text = tokio::task::spawn_blocking(move || {
            build_repo_map(&root, &RepoMapOptions::default())
                .map(|m| m.text)
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        let map: Arc<str> = text.into();
        self.maps
            .lock()
            .expect("map cache")
            .insert(key, map.clone());
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_depends_only_on_map_and_tools_and_tail_holds_the_volatile_state() {
        let a = StablePrefix::new("src/a.rs:\n  fn a()\n", vec![]);
        let b = StablePrefix::new("src/a.rs:\n  fn a()\n", vec![]);
        assert_eq!(a.system, b.system);
        assert!(a.system.contains("# Repository map"));
        assert!(
            !StablePrefix::new("", vec![])
                .system
                .contains("Repository map")
        );
        let tail = tail_message("fix it", " M src/a.rs\n");
        assert!(tail.starts_with("fix it\n\n[current `git status --short`]\n M src/a.rs"));
        assert!(tail_message("x", "").ends_with("(clean)"));
        assert!(!a.system.contains("status"));
    }
}
