//! Code context for agents: a PageRank-ranked structural repo map (Tree-sitter) and a
//! tool-output trimmer.

pub mod audit;
pub mod chunk;
mod extract;
pub mod index;
pub mod ledger;
pub mod provenance;
mod rank;
mod repomap;
mod trim;

pub use extract::{Definition, FileSymbols, Lang, extract, is_test_path};
pub use rank::{build_edges, pagerank};
pub use repomap::{RepoMap, RepoMapOptions, build_repo_map, estimate_tokens};
pub use trim::{TrimOptions, Trimmed, trim_output};

#[derive(Debug, thiserror::Error)]
pub enum ContextError {
    #[error("walking the project failed: {0}")]
    Walk(String),
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn write(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    #[test]
    fn map_ranks_shared_code_first_and_respects_gitignore() {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), ".gitignore", "ignored/\n");
        write(
            root.path(),
            "src/core.rs",
            "pub struct Engine;\npub fn start_engine() {}\n",
        );
        write(
            root.path(),
            "src/a.rs",
            "fn a() { start_engine(); let _ = Engine; }\n",
        );
        write(root.path(), "src/b.py", "def b():\n    start_engine()\n");
        write(
            root.path(),
            "ignored/skip.rs",
            "pub fn skipped_symbol() {}\n",
        );
        let map = build_repo_map(root.path(), &RepoMapOptions::default()).unwrap();
        assert!(
            map.text
                .starts_with("src/core.rs:\n  pub struct Engine;\n  pub fn start_engine()\n"),
            "{}",
            map.text
        );
        assert!(!map.text.contains("skipped_symbol"));
        assert_eq!(map.files_total, 3);
        assert_eq!(map.files_shown, 3);
    }

    #[test]
    fn budget_is_never_exceeded_and_focus_reorders() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..40 {
            write(
                root.path(),
                &format!("src/m{i:02}.rs"),
                &format!("pub fn func_number_{i:02}() {{}}\npub struct Type{i:02};\n"),
            );
        }
        write(root.path(), "src/user.rs", "fn u() { func_number_07(); }\n");
        let small = RepoMapOptions {
            token_budget: 60,
            ..Default::default()
        };
        let map = build_repo_map(root.path(), &small).unwrap();
        assert!(map.tokens <= 60, "{} tokens", map.tokens);
        assert!(map.files_shown < map.files_total);
        let focused = RepoMapOptions {
            focus: vec!["src/user.rs".into()],
            ..small
        };
        let map = build_repo_map(root.path(), &focused).unwrap();
        assert!(map.text.starts_with("src/m07.rs:"), "{}", map.text);
        assert!(!map.text.contains("src/user.rs"));
    }

    #[test]
    fn anvil_workspace_map_is_byte_identical_across_runs_and_within_budget() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let opts = RepoMapOptions::default();
        let first = build_repo_map(&root, &opts).unwrap();
        let second = build_repo_map(&root, &opts).unwrap();
        assert_eq!(first.text, second.text);
        assert!(
            first.tokens <= opts.token_budget && first.tokens > opts.token_budget / 2,
            "{} tokens",
            first.tokens
        );
        assert!(first.files_total > 20);
        assert!(!first.text.contains("target/"));
    }
}
