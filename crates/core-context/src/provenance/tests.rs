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
    // the vendor-neutral marker from AGENTS.md (.invalid never delivers mail)
    commit(
        d.path(),
        "g.txt",
        "anvil marker\n",
        "x\n\nAssisted-by: Kiro <agent@anvil.invalid>",
        None,
    );
    let r = d.path();
    assert_eq!(first_line_ai(r, "g.txt"), Some(true));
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
