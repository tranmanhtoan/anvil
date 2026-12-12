//! Deterministic structural repo map: files ranked by PageRank, each listing its key
//! definitions, cut to a token budget.

use std::path::Path;

use ignore::WalkBuilder;

use crate::ContextError;
use crate::extract::{FileSymbols, Lang, extract, is_test_path};
use crate::rank::{build_edges, pagerank};

#[derive(Debug, Clone)]
pub struct RepoMapOptions {
    /// Upper bound on the rendered map, in estimated tokens (see [`estimate_tokens`]).
    pub token_budget: usize,
    /// Project-relative paths (`/` separators) being edited. Their dependencies rank higher,
    /// and they are left out of the map because the agent already has them in context.
    pub focus: Vec<String>,
    /// Files larger than this are skipped (generated or vendored code).
    pub max_file_bytes: u64,
    /// Definitions listed per file; the most referenced ones win.
    pub max_defs_per_file: usize,
}

impl Default for RepoMapOptions {
    fn default() -> Self {
        Self {
            token_budget: 1000,
            focus: Vec::new(),
            max_file_bytes: 256 * 1024,
            max_defs_per_file: 12,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RepoMap {
    pub text: String,
    pub tokens: usize,
    /// Source files that were parsed.
    pub files_total: usize,
    /// Files that made it into the map.
    pub files_shown: usize,
}

/// Rough token count (about 4 characters per token); no tokenizer dependency.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

struct Parsed {
    path: String,
    symbols: FileSymbols,
}

fn collect(root: &Path, opts: &RepoMapOptions) -> Result<Vec<Parsed>, ContextError> {
    let mut walker = WalkBuilder::new(root);
    walker.require_git(false).sort_by_file_path(|a, b| a.cmp(b));
    let mut out = Vec::new();
    for entry in walker.build() {
        let entry = entry.map_err(|e| ContextError::Walk(e.to_string()))?;
        let path = entry.path();
        let Some(lang) = Lang::from_path(path) else {
            continue;
        };
        if is_test_path(path.strip_prefix(root).unwrap_or(path)) {
            continue;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        if entry
            .metadata()
            .map(|m| m.len() > opts.max_file_bytes)
            .unwrap_or(true)
        {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(path) else {
            continue;
        };
        let Some(symbols) = extract(lang, &source) else {
            continue;
        };
        let rel = path.strip_prefix(root).unwrap_or(path);
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        out.push(Parsed { path: rel, symbols });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

pub fn build_repo_map(root: &Path, opts: &RepoMapOptions) -> Result<RepoMap, ContextError> {
    let files = collect(root, opts)?;
    let symbols: Vec<&FileSymbols> = files.iter().map(|f| &f.symbols).collect();
    let focus: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| opts.focus.contains(&f.path))
        .map(|(i, _)| i)
        .collect();
    let rank = pagerank(&build_edges(&symbols), &focus);

    let mut order: Vec<usize> = (0..files.len())
        .filter(|i| !files[*i].symbols.defs.is_empty() && !focus.contains(i))
        .collect();
    order.sort_by(|&a, &b| {
        rank[b]
            .partial_cmp(&rank[a])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| files[a].path.cmp(&files[b].path))
    });

    let mut text = String::new();
    let mut shown = 0;
    'files: for i in order {
        let mut lines = vec![format!("{}:", files[i].path)];
        lines.extend(
            pick_defs(i, &files, opts.max_defs_per_file)
                .into_iter()
                .map(|d| format!("{}{}", "  ".repeat(d.depth + 1), d.signature)),
        );
        let mut added_def = false;
        let mark = text.len();
        for (n, line) in lines.iter().enumerate() {
            if estimate_tokens(&text) + estimate_tokens(line) + 1 > opts.token_budget {
                if !added_def {
                    text.truncate(mark);
                }
                break 'files;
            }
            text.push_str(line);
            text.push('\n');
            added_def |= n > 0;
        }
        shown += 1;
    }
    Ok(RepoMap {
        tokens: estimate_tokens(&text),
        text,
        files_total: files.len(),
        files_shown: shown,
    })
}

/// The definitions of file `i` worth listing, in source order.
fn pick_defs(i: usize, files: &[Parsed], max: usize) -> Vec<&crate::extract::Definition> {
    let defs = &files[i].symbols.defs;
    if defs.len() <= max {
        return defs.iter().collect();
    }
    let external = |name: &str| {
        files
            .iter()
            .enumerate()
            .filter(|(j, f)| *j != i && f.symbols.refs.contains_key(name))
            .count()
    };
    let mut scored: Vec<(usize, usize)> = defs
        .iter()
        .enumerate()
        .map(|(k, d)| (external(&d.name), k))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut keep: Vec<usize> = scored.into_iter().take(max).map(|(_, k)| k).collect();
    keep.sort_unstable();
    keep.into_iter().map(|k| &defs[k]).collect()
}
