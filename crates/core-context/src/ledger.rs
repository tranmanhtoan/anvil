//! The AI line ledger: which added lines of an applied session diff count as evidence.
use xxhash_rust::xxh3::xxh3_64;

use crate::provenance::LEDGER_MIN_NONWS;

/// Key of a line in the ledger: `xxh3_64` of the trimmed line, cast to `i64` for SQLite.
pub fn line_hash(line: &str) -> i64 {
    xxh3_64(line.trim().as_bytes()) as i64
}

/// A line is worth recording when it has at least `LEDGER_MIN_NONWS` non-whitespace characters
/// and an alphanumeric. Trivial lines (`}`, `end`, `import os`) are never evidence.
pub fn line_qualifies(line: &str) -> bool {
    let t = line.trim();
    t.chars().filter(|c| !c.is_whitespace()).count() >= LEDGER_MIN_NONWS
        && t.chars().any(|c| c.is_alphanumeric())
}

/// `(relative path, line_hash)` for every qualifying added line of a unified diff.
/// Deleted files (`+++ /dev/null`) contribute nothing. Paths come from the `+++ b/<path>` header.
pub fn qualifying_line_hashes(diff: &str) -> Vec<(String, i64)> {
    let mut out = Vec::new();
    let mut path: Option<String> = None;
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            path = rest
                .strip_prefix("b/")
                .map(|p| p.trim_end_matches('\t').to_string());
        } else if line.starts_with("diff --git") {
            path = None;
        } else if line.starts_with("--- ") {
        } else if let (Some(p), Some(added)) = (&path, line.strip_prefix('+'))
            && line_qualifies(added)
        {
            out.push((p.clone(), line_hash(added)));
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_substantial_added_lines_are_recorded() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,5 @@\n context line stays here\n+let total = compute_total(items);\n+}\n+end\n+import os\n+    let total = compute_total(items);\n-removed_line_with_long_text();\n";
        let got = qualifying_line_hashes(diff);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            got[0],
            (
                "src/a.rs".into(),
                line_hash("let total = compute_total(items);")
            )
        );
    }

    #[test]
    fn deleted_files_record_nothing() {
        let diff = "diff --git a/old.rs b/old.rs\ndeleted file mode 100644\n--- a/old.rs\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-fn long_function_name() {}\n-another_long_statement();\n";
        assert!(qualifying_line_hashes(diff).is_empty());
    }

    #[test]
    fn hash_ignores_surrounding_whitespace() {
        assert_eq!(line_hash("  x = 1  "), line_hash("x = 1"));
        assert!(!line_qualifies("-------------------"));
    }
}
