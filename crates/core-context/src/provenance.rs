//! Who wrote each line: read-only git metadata plus the session ledger.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};

use anvil_protocol::{Basis, Provenance};
use regex::Regex;

use crate::ledger::line_hash;

/// Minimum non-whitespace characters for a line to enter the ledger.
pub const LEDGER_MIN_NONWS: usize = 12;
/// A chunk's ledger evidence counts only with at least this many ledger-hit lines.
pub const LEDGER_MIN_LINES: usize = 3;
/// A chunk is `ai` when at least this share of its non-blank lines is AI-authored.
pub const AI_LINE_RATIO: f64 = 0.5;
/// Files over this many lines use the file's last commit for every line.
pub const BLAME_MAX_LINES: usize = 5_000;

const ZERO_SHA: &str = "0000000000000000000000000000000000000000";
const BUILTIN_EMAIL: &str = r"^(agent@anvil\.invalid|noreply@anthropic\.com|codex@openai\.com|noreply@openai\.com|aider@aider\.chat|[0-9]*\+?(copilot|claude|codex)[a-z0-9-]*(\[bot\])?@users\.noreply\.github\.com)$";

static TRAILER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?im)^(co-authored-by|generated-by|assisted-by):\s*[^<\n]*<([^>\n]+)>\s*$")
        .expect("trailer pattern")
});

/// What git says about one line's commit. A line with no commit evidence is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineEvidence {
    pub ai: bool,
}

pub trait ProvenanceSource: Send + Sync {
    fn git_available(&self) -> bool;
    fn head_commit(&self) -> Option<String>;
    /// One entry per line of the file (`line_count` entries).
    fn git_lines(&self, path: &str, line_count: usize) -> Vec<Option<LineEvidence>>;
    /// Ledger hashes recorded for the path.
    fn ledger_hashes(&self, path: &str) -> HashSet<i64>;
}

/// Labels the chunk covering `lines[start-1..end]` (1-based, inclusive).
pub fn label_chunk(
    lines: &[&str],
    start_line: u32,
    end_line: u32,
    git: &[Option<LineEvidence>],
    ledger: &HashSet<i64>,
) -> (Provenance, Basis) {
    let mut git_seen = false;
    let mut hits: Vec<bool> = Vec::new();
    let mut git_ai: Vec<bool> = Vec::new();
    for n in start_line..=end_line {
        let Some(line) = lines.get(n as usize - 1) else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let ev = git.get(n as usize - 1).copied().flatten();
        git_seen |= ev.is_some();
        git_ai.push(ev.is_some_and(|e| e.ai));
        hits.push(ledger.contains(&line_hash(line)));
    }
    let nonblank = hits.len();
    if nonblank == 0 {
        return (Provenance::Human, Basis::None);
    }
    let use_ledger = hits.iter().filter(|h| **h).count() >= LEDGER_MIN_LINES;
    let ai_lines = git_ai
        .iter()
        .zip(&hits)
        .filter(|(g, h)| **g || (use_ledger && **h))
        .count();
    let prov = if ai_lines as f64 / nonblank as f64 >= AI_LINE_RATIO {
        Provenance::Ai
    } else {
        Provenance::Human
    };
    let basis = match (git_seen, use_ledger) {
        (true, true) => Basis::Mixed,
        (true, false) => Basis::Git,
        (false, true) => Basis::Ledger,
        (false, false) => Basis::None,
    };
    (prov, basis)
}

/// Reads `agent_email_patterns` from `<data_dir>/provenance.toml`; an absent or broken file gives none.
pub fn load_extra_patterns(data_dir: &Path) -> Vec<String> {
    #[derive(serde::Deserialize, Default)]
    struct File {
        #[serde(default)]
        agent_email_patterns: Vec<String>,
    }
    let Ok(raw) = std::fs::read_to_string(data_dir.join("provenance.toml")) else {
        return Vec::new();
    };
    match toml::from_str::<File>(&raw) {
        Ok(f) => f.agent_email_patterns,
        Err(e) => {
            tracing::warn!("ignoring provenance.toml: {e}");
            Vec::new()
        }
    }
}

/// Read-only git access (`rev-parse`, `blame`, `show`, `log`) with `GIT_OPTIONAL_LOCKS=0`.
pub struct GitProvenance {
    root: PathBuf,
    available: bool,
    head: Option<String>,
    email_res: Vec<Regex>,
    commits: Mutex<HashMap<String, bool>>,
}

impl GitProvenance {
    pub fn new(root: &Path, extra_email_patterns: &[String]) -> Self {
        let mut email_res = vec![Regex::new(&format!("(?i){BUILTIN_EMAIL}")).expect("builtin")];
        for p in extra_email_patterns {
            match Regex::new(&format!("(?i)^(?:{p})$")) {
                Ok(r) => email_res.push(r),
                Err(e) => tracing::warn!("skipping invalid agent email pattern {p:?}: {e}"),
            }
        }
        let mut g = Self {
            root: root.to_path_buf(),
            available: false,
            head: None,
            email_res,
            commits: Mutex::new(HashMap::new()),
        };
        g.available = g
            .git(&["rev-parse", "--is-inside-work-tree"])
            .is_some_and(|o| o.trim() == "true");
        if g.available {
            g.head = g.git(&["rev-parse", "HEAD"]).map(|s| s.trim().to_string());
        }
        g
    }

    fn git(&self, args: &[&str]) -> Option<String> {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn is_agent_email(&self, email: &str) -> bool {
        let e = email.trim();
        self.email_res.iter().any(|r| r.is_match(e))
    }

    /// True when the commit's author or committer email, or a trailer email, names an agent.
    fn commit_is_ai(&self, sha: &str) -> bool {
        if let Some(v) = self.commits.lock().unwrap().get(sha) {
            return *v;
        }
        let ai = self
            .git(&["show", "-s", "--format=%ae%x1f%ce%x1f%B", sha])
            .is_some_and(|out| {
                let mut parts = out.splitn(3, '\u{1f}');
                let (a, c, body) = (parts.next(), parts.next(), parts.next().unwrap_or(""));
                a.is_some_and(|e| self.is_agent_email(e))
                    || c.is_some_and(|e| self.is_agent_email(e))
                    || TRAILER
                        .captures_iter(body)
                        .any(|m| self.is_agent_email(&m[2]))
            });
        self.commits.lock().unwrap().insert(sha.to_string(), ai);
        ai
    }

    fn evidence(&self, sha: &str) -> Option<LineEvidence> {
        (sha != ZERO_SHA).then(|| LineEvidence {
            ai: self.commit_is_ai(sha),
        })
    }
}

impl ProvenanceSource for GitProvenance {
    fn git_available(&self) -> bool {
        self.available
    }

    fn head_commit(&self) -> Option<String> {
        self.head.clone()
    }

    fn git_lines(&self, path: &str, line_count: usize) -> Vec<Option<LineEvidence>> {
        let none = vec![None; line_count];
        if !self.available || line_count == 0 {
            return none;
        }
        if line_count > BLAME_MAX_LINES {
            let sha = self
                .git(&["log", "-1", "--format=%H", "--", path])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            return match sha.and_then(|s| self.evidence(&s)) {
                Some(e) => vec![Some(e); line_count],
                None => none,
            };
        }
        let Some(out) = self.git(&["blame", "--line-porcelain", "-w", "--", path]) else {
            return none;
        };
        let mut lines = vec![None; line_count];
        let mut expecting_header = true;
        let mut idx = 0usize;
        let mut sha = "";
        for l in out.lines() {
            if expecting_header {
                sha = l.split(' ').next().unwrap_or("");
                expecting_header = false;
            } else if l.starts_with('\t') {
                if idx < line_count {
                    lines[idx] = self.evidence(sha);
                }
                idx += 1;
                expecting_header = true;
            }
        }
        lines
    }

    fn ledger_hashes(&self, _path: &str) -> HashSet<i64> {
        HashSet::new()
    }
}

/// Git evidence (when the project is a git repository) plus ledger rows loaded from the store.
pub struct CombinedSource {
    pub git: Option<GitProvenance>,
    pub ledger: HashMap<String, HashSet<i64>>,
}

impl ProvenanceSource for CombinedSource {
    fn git_available(&self) -> bool {
        self.git.as_ref().is_some_and(|g| g.git_available())
    }

    fn head_commit(&self) -> Option<String> {
        self.git.as_ref().and_then(|g| g.head_commit())
    }

    fn git_lines(&self, path: &str, line_count: usize) -> Vec<Option<LineEvidence>> {
        match &self.git {
            Some(g) => g.git_lines(path, line_count),
            None => vec![None; line_count],
        }
    }

    fn ledger_hashes(&self, path: &str) -> HashSet<i64> {
        self.ledger.get(path).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests;
