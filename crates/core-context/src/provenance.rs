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
const BUILTIN_EMAIL: &str = r"^(noreply@anthropic\.com|codex@openai\.com|noreply@openai\.com|aider@aider\.chat|[0-9]*\+?(copilot|claude|codex)[a-z0-9-]*(\[bot\])?@users\.noreply\.github\.com)$";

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
mod tests {
    use super::*;

    fn git_ok() -> bool {
        Command::new("git").arg("--version").output().is_ok()
    }

    fn run(dir: &Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    fn init(dir: &Path) {
        run(dir, &["init", "-q", "-b", "main"]);
        run(dir, &["config", "user.name", "Dev"]);
        run(dir, &["config", "user.email", "dev@example.org"]);
        run(dir, &["config", "commit.gpgsign", "false"]);
    }

    fn commit(dir: &Path, file: &str, body: &str, msg: &str, author: Option<&str>) {
        std::fs::write(dir.join(file), body).unwrap();
        run(dir, &["add", file]);
        let mut args = vec!["commit", "-q", "-m", msg];
        let a;
        if let Some(email) = author {
            a = format!("--author=Bot <{email}>");
            args.push(&a);
        }
        run(dir, &args);
    }

    fn first_line_ai(dir: &Path, file: &str) -> Option<bool> {
        let g = GitProvenance::new(dir, &[]);
        g.git_lines(file, 1)[0].map(|e| e.ai)
    }

    macro_rules! need_git {
        () => {
            if !git_ok() {
                eprintln!("skipping: git is not installed");
                return;
            }
        };
    }

    #[test]
    fn commit_classification_by_email_only() {
        need_git!();
        let d = tempfile::tempdir().unwrap();
        init(d.path());
        commit(d.path(), "h.txt", "human line\n", "plain", None);
        commit(
            d.path(),
            "a.txt",
            "ai line\n",
            "x\n\nCo-authored-by: Claude <noreply@anthropic.com>",
            None,
        );
        commit(
            d.path(),
            "b.txt",
            "lookalike\n",
            "x\n\nCo-authored-by: Claude Dupont <claude@example.org>",
            None,
        );
        commit(
            d.path(),
            "c.txt",
            "named cursor\n",
            "x",
            Some("cursor@example.org"),
        );
        commit(
            d.path(),
            "e.txt",
            "bot email\n",
            "x",
            Some("copilot@users.noreply.github.com"),
        );
        commit(
            d.path(),
            "f.txt",
            "trailer only\n",
            "x\n\nGenerated-By: Claude Code",
            None,
        );
        let r = d.path();
        assert_eq!(first_line_ai(r, "h.txt"), Some(false));
        assert_eq!(first_line_ai(r, "a.txt"), Some(true));
        assert_eq!(first_line_ai(r, "b.txt"), Some(false));
        assert_eq!(first_line_ai(r, "c.txt"), Some(false));
        assert_eq!(first_line_ai(r, "e.txt"), Some(true));
        assert_eq!(first_line_ai(r, "f.txt"), Some(false));
    }

    #[test]
    fn untracked_and_uncommitted_lines_have_no_evidence() {
        need_git!();
        let d = tempfile::tempdir().unwrap();
        init(d.path());
        commit(
            d.path(),
            "t.txt",
            "one\n",
            "x",
            Some("noreply@anthropic.com"),
        );
        std::fs::write(d.path().join("t.txt"), "one\ntwo\n").unwrap();
        std::fs::write(d.path().join("u.txt"), "x\n").unwrap();
        let g = GitProvenance::new(d.path(), &[]);
        assert!(g.git_available() && g.head_commit().is_some());
        let lines = g.git_lines("t.txt", 2);
        assert_eq!(lines[0], Some(LineEvidence { ai: true }));
        assert_eq!(lines[1], None);
        assert_eq!(g.git_lines("u.txt", 1), vec![None]);
        // The all-zero SHA never reaches `git show`, so it is never cached either.
        assert!(!g.commits.lock().unwrap().contains_key(ZERO_SHA));
    }

    #[test]
    fn a_non_git_directory_is_unavailable_and_does_not_panic() {
        need_git!();
        let d = tempfile::tempdir().unwrap();
        let g = GitProvenance::new(d.path(), &[]);
        assert!(!g.git_available());
        assert_eq!(g.head_commit(), None);
        assert_eq!(g.git_lines("a.txt", 3), vec![None, None, None]);
    }

    #[test]
    fn large_files_use_the_last_commit() {
        need_git!();
        let d = tempfile::tempdir().unwrap();
        init(d.path());
        let body = "line\n".repeat(BLAME_MAX_LINES + 1);
        commit(d.path(), "big.txt", &body, "x", Some("aider@aider.chat"));
        let g = GitProvenance::new(d.path(), &[]);
        let lines = g.git_lines("big.txt", BLAME_MAX_LINES + 1);
        assert!(lines.iter().all(|l| *l == Some(LineEvidence { ai: true })));
    }

    #[test]
    fn invalid_user_patterns_are_skipped_and_valid_ones_apply() {
        need_git!();
        let d = tempfile::tempdir().unwrap();
        init(d.path());
        commit(d.path(), "a.txt", "x\n", "x", Some("bot@corp.example"));
        let g = GitProvenance::new(d.path(), &["(".into(), r"bot@corp\.example".into()]);
        assert_eq!(g.git_lines("a.txt", 1)[0], Some(LineEvidence { ai: true }));
    }

    #[test]
    fn provenance_toml_loader() {
        let d = tempfile::tempdir().unwrap();
        assert!(load_extra_patterns(d.path()).is_empty());
        std::fs::write(
            d.path().join("provenance.toml"),
            "agent_email_patterns = [\"a@b\"]\n",
        )
        .unwrap();
        assert_eq!(load_extra_patterns(d.path()), ["a@b"]);
        std::fs::write(d.path().join("provenance.toml"), "not toml [").unwrap();
        assert!(load_extra_patterns(d.path()).is_empty());
    }

    fn text(n: usize) -> Vec<String> {
        (0..n)
            .map(|i| format!("statement number {i} here"))
            .collect()
    }

    fn label(
        lines: &[String],
        git: &[Option<LineEvidence>],
        ledger: &HashSet<i64>,
    ) -> (Provenance, Basis) {
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        label_chunk(&refs, 1, lines.len() as u32, git, ledger)
    }

    #[test]
    fn the_ratio_boundary_is_inclusive_at_half() {
        let lines = text(100);
        let ev = |n: usize| -> Vec<Option<LineEvidence>> {
            (0..100).map(|i| Some(LineEvidence { ai: i < n })).collect()
        };
        assert_eq!(
            label(&lines, &ev(49), &HashSet::new()),
            (Provenance::Human, Basis::Git)
        );
        assert_eq!(
            label(&lines, &ev(50), &HashSet::new()),
            (Provenance::Ai, Basis::Git)
        );
    }

    #[test]
    fn ledger_needs_three_lines() {
        let lines = text(4);
        let none = vec![None; 4];
        let set = |n: usize| -> HashSet<i64> { lines[..n].iter().map(|l| line_hash(l)).collect() };
        assert_eq!(
            label(&lines, &none, &set(2)),
            (Provenance::Human, Basis::None)
        );
        assert_eq!(
            label(&lines, &none, &set(3)),
            (Provenance::Ai, Basis::Ledger)
        );
    }

    #[test]
    fn trivial_lines_with_stray_ledger_rows_do_not_flip_human_code() {
        let mut lines: Vec<String> = ["}", "end", "}", "end", "}", "end"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        lines.extend(text(10));
        let ledger: HashSet<i64> = [line_hash("}"), line_hash("end")].into();
        let git = vec![Some(LineEvidence { ai: false }); lines.len()];
        assert_eq!(label(&lines, &git, &ledger).0, Provenance::Human);
    }

    #[test]
    fn mixed_basis_and_all_blank_chunks() {
        let lines = text(4);
        let git = vec![Some(LineEvidence { ai: false }); 4];
        let set: HashSet<i64> = lines[..3].iter().map(|l| line_hash(l)).collect();
        assert_eq!(label(&lines, &git, &set), (Provenance::Ai, Basis::Mixed));
        assert_eq!(
            label_chunk(&["", " "], 1, 2, &[], &HashSet::new()),
            (Provenance::Human, Basis::None)
        );
    }
}
