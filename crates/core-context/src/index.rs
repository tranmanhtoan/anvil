//! Walks a project and turns it into classified knowledge chunks.
use std::path::Path;

use anvil_protocol::{
    AuditCounts, Basis, ChunkRecord, IndexParams, Provenance,
    secrets::{contains_secret, is_secret_filename},
};
use ignore::WalkBuilder;

use crate::ContextError;
use crate::audit::{ChunkDraft, build_report, classify, is_data_file};
use crate::chunk::{chunk_text, content_hash, normalize};
use crate::provenance::{ProvenanceSource, label_chunk};

/// Files over this size become one synthetic chunk without text.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexOutput {
    pub records: Vec<ChunkRecord>,
    pub counts: AuditCounts,
    pub files_scanned: u64,
    pub files_skipped: u64,
    pub git_available: bool,
    pub head_commit: Option<String>,
}

fn synthetic(path: &str, secret: bool) -> ChunkDraft {
    ChunkDraft {
        path: path.to_string(),
        start_line: 1,
        end_line: 1,
        content_hash: content_hash(&format!("synthetic:{path}")),
        text: None,
        provenance: Provenance::Human,
        basis: Basis::None,
        secret,
        data_file: !secret,
        too_short: false,
    }
}

/// Indexes `root`. Never writes anything: git is only read, and files are only read.
pub fn run_index(
    root: &Path,
    params: &IndexParams,
    prov: &dyn ProvenanceSource,
) -> Result<IndexOutput, ContextError> {
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .parents(false)
        .git_global(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    for entry in walker {
        let entry = entry.map_err(|e| ContextError::Walk(e.to_string()))?;
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        files.push((rel, entry.path().to_path_buf()));
    }
    files.sort();

    let mut drafts = Vec::new();
    let (mut scanned, mut skipped) = (0u64, 0u64);
    for (rel, abs) in files {
        scanned += 1;
        let secret_file = is_secret_filename(&rel);
        let oversize = std::fs::metadata(&abs).is_ok_and(|m| m.len() > MAX_FILE_BYTES);
        if oversize {
            skipped += 1;
            drafts.push(synthetic(&rel, secret_file));
            continue;
        }
        let bytes = match std::fs::read(&abs) {
            Ok(b) => b,
            Err(e) => {
                tracing::debug!("skipping unreadable {rel}: {e}");
                skipped += 1;
                continue;
            }
        };
        let is_binary = bytes.iter().take(8192).any(|b| *b == 0);
        let text = if is_binary {
            None
        } else {
            String::from_utf8(bytes).ok()
        };
        let Some(text) = text else {
            skipped += 1;
            drafts.push(synthetic(&rel, secret_file));
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        let data = is_data_file(&rel, &text);
        let (git, ledger) = if secret_file {
            (Vec::new(), Default::default())
        } else {
            (prov.git_lines(&rel, lines.len()), prov.ledger_hashes(&rel))
        };
        for c in chunk_text(&text, params.max_chunk_chars as usize) {
            let (provenance, basis) = if secret_file {
                (Provenance::Human, Basis::None)
            } else {
                label_chunk(&lines, c.start_line, c.end_line, &git, &ledger)
            };
            drafts.push(ChunkDraft {
                path: rel.clone(),
                start_line: c.start_line,
                end_line: c.end_line,
                content_hash: content_hash(&c.text),
                provenance,
                basis,
                secret: secret_file || contains_secret(&c.text),
                data_file: data,
                too_short: normalize(&c.text).chars().count() < params.min_chunk_chars as usize,
                text: Some(c.text),
            });
        }
    }
    let records = classify(drafts, params.include_ai);
    let counts =
        build_report(&records, params.include_ai).map_err(|e| ContextError::Walk(e.to_string()))?;
    Ok(IndexOutput {
        records,
        counts,
        files_scanned: scanned,
        files_skipped: skipped,
        git_available: prov.git_available(),
        head_commit: prov.head_commit(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::process::Command;

    use anvil_protocol::ChunkOutcome;

    use super::*;
    use crate::provenance::{CombinedSource, GitProvenance};

    fn write(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn git(dir: &Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    fn nogit() -> CombinedSource {
        CombinedSource {
            git: None,
            ledger: HashMap::new(),
        }
    }

    fn para(tag: &str) -> String {
        format!(
            "{tag}: this paragraph is long enough to pass the minimum chunk length rule easily.\n"
        )
    }

    fn outcome_of(out: &IndexOutput, path: &str) -> Vec<ChunkOutcome> {
        out.records
            .iter()
            .filter(|r| r.path == path)
            .map(|r| r.outcome)
            .collect()
    }

    #[test]
    fn the_ac10_fixture_matches_the_hand_computed_report() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("skipping: git is not installed");
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        git(r, &["init", "-q", "-b", "main"]);
        git(r, &["config", "user.name", "Dev"]);
        git(r, &["config", "user.email", "dev@example.org"]);
        git(r, &["config", "commit.gpgsign", "false"]);
        write(r, "h1.md", &para("alpha"));
        write(r, "h2.md", &para("beta"));
        write(r, "h3.md", &para("gamma"));
        write(r, "z_copy.md", &para("alpha"));
        write(r, "tiny.txt", "hi\n");
        write(
            r,
            "data.json",
            &format!("{{\"k\": \"{}\"}}\n", "v".repeat(100)),
        );
        git(r, &["add", "."]);
        git(r, &["commit", "-q", "-m", "human work"]);
        write(r, "ai.md", &para("delta"));
        git(r, &["add", "ai.md"]);
        git(
            r,
            &[
                "commit",
                "-q",
                "-m",
                "ai work",
                "--author=Bot <noreply@anthropic.com>",
            ],
        );
        write(r, ".env", "API_KEY=super-secret-value-123456\n");

        let src = CombinedSource {
            git: Some(GitProvenance::new(r, &[])),
            ledger: HashMap::new(),
        };
        let out = run_index(r, &IndexParams::default(), &src).unwrap();
        let c = out.counts;
        assert_eq!(c.chunks_total, 8);
        assert_eq!(c.kept, 3);
        assert_eq!(c.duplicates_removed, 1);
        assert_eq!(c.too_short_removed, 1);
        assert_eq!(c.data_file_removed, 1);
        assert_eq!(c.secret_removed, 1);
        assert_eq!(c.ai_authored_excluded, 1);
        assert_eq!(c.ai_authored_total, 1);
        assert_eq!(c.human_total, 6);
        assert_eq!((c.basis.git, c.basis.none), (7, 0));
        assert_eq!(out.files_scanned, 8);
        assert!(out.git_available && out.head_commit.is_some());
        assert_eq!(outcome_of(&out, "ai.md"), [ChunkOutcome::AiExcluded]);
        assert_eq!(outcome_of(&out, "z_copy.md"), [ChunkOutcome::Duplicate]);
        // The .env text is nowhere in the output.
        assert!(!format!("{:?}", out.records).contains("super-secret"));
        // Rerun gives identical output.
        assert_eq!(out, run_index(r, &IndexParams::default(), &src).unwrap());
        // With include_ai the AI chunk is kept and nothing is excluded.
        let all = run_index(
            r,
            &IndexParams {
                include_ai: true,
                ..Default::default()
            },
            &src,
        )
        .unwrap();
        assert_eq!((all.counts.kept, all.counts.ai_authored_excluded), (4, 0));
    }

    #[test]
    fn hidden_dirs_are_indexed_and_gitignore_is_honored_without_git() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        write(r, ".gitignore", "skip.txt\n");
        write(r, "skip.txt", &para("ignored"));
        write(r, ".kiro/specs/x/design.md", &para("design"));
        write(r, ".git/config", &para("never"));
        let out = run_index(r, &IndexParams::default(), &nogit()).unwrap();
        let paths: Vec<&str> = out.records.iter().map(|c| c.path.as_str()).collect();
        assert!(paths.contains(&".kiro/specs/x/design.md"), "{paths:?}");
        assert!(!paths.contains(&"skip.txt"));
        assert!(!paths.iter().any(|p| p.starts_with(".git/")));
        assert!(!out.git_available);
    }

    #[test]
    fn a_token_chunk_is_secret_removed_and_its_text_never_stored() {
        let d = tempfile::tempdir().unwrap();
        let token = format!("ghp_{}", "a".repeat(36));
        let body = format!("{}\ntoken = {token}\n", para("clean"));
        write(d.path(), "notes.md", &body);
        let params = IndexParams {
            max_chunk_chars: 100,
            ..Default::default()
        };
        let out = run_index(d.path(), &params, &nogit()).unwrap();
        assert_eq!(out.counts.secret_removed, 1);
        assert_eq!(out.counts.kept, 1);
        assert!(!format!("{:?}", out.records).contains(&token));
    }

    #[test]
    fn binary_and_oversize_files_are_one_synthetic_chunk_each() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(
            d.path().join("big.txt"),
            vec![b'a'; MAX_FILE_BYTES as usize + 1],
        )
        .unwrap();
        let out = run_index(d.path(), &IndexParams::default(), &nogit()).unwrap();
        assert_eq!(out.files_skipped, 2);
        assert_eq!(out.counts.chunks_total, 2);
        assert_eq!(out.counts.data_file_removed, 2);
        assert!(out.records.iter().all(|r| r.text.is_none()));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed_and_unreadable_files_are_skipped() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "o.md", &para("outside"));
        symlink(outside.path().join("o.md"), d.path().join("link.md")).unwrap();
        symlink(outside.path(), d.path().join("linkdir")).unwrap();
        write(d.path(), "locked.md", &para("locked"));
        std::fs::set_permissions(
            d.path().join("locked.md"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let readable = std::fs::read(d.path().join("locked.md")).is_ok();
        let out = run_index(d.path(), &IndexParams::default(), &nogit()).unwrap();
        assert!(out.records.iter().all(|r| !r.path.starts_with("link")));
        if !readable {
            assert_eq!(out.files_skipped, 1);
            assert_eq!(out.counts.chunks_total, 0);
        }
        std::fs::set_permissions(
            d.path().join("locked.md"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    }

    #[test]
    fn ledger_evidence_labels_an_uncommitted_chunk_as_ai() {
        let d = tempfile::tempdir().unwrap();
        let body = "let first = compute_first_value();\nlet second = compute_second_value();\nlet third = compute_third_value();\nlet fourth = compute_fourth_value();\n";
        write(d.path(), "new.rs", body);
        let hashes: HashSet<i64> = body.lines().map(crate::ledger::line_hash).collect();
        let src = CombinedSource {
            git: None,
            ledger: HashMap::from([("new.rs".to_string(), hashes)]),
        };
        let out = run_index(d.path(), &IndexParams::default(), &src).unwrap();
        assert_eq!(out.records[0].provenance, Provenance::Ai);
        assert_eq!(out.records[0].basis, Basis::Ledger);
        assert_eq!(out.counts.ai_authored_excluded, 1);
    }
}
