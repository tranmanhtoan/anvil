//! `knowledge/index.jsonl` inside a pack: import validation and a streaming search.
use std::io::{BufRead, BufReader};
use std::path::Path;

use anvil_protocol::secrets::contains_secret;
use anvil_protocol::{Provenance, SearchHit};
use serde::{Deserialize, Serialize};

use super::manifest::check_rel_path;
use super::{PackError, PackResult};

pub const MAX_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_LINES: usize = 20_000;
pub const MAX_LINE_BYTES: usize = 16 * 1024;
const SNIPPET_CHARS: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexLine {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub provenance: String,
    pub text: String,
}

fn bad(line: usize, msg: impl std::fmt::Display) -> PackError {
    PackError::Invalid(format!("knowledge/index.jsonl line {line}: {msg}"))
}

fn check_line(n: usize, raw: &str) -> PackResult<IndexLine> {
    if raw.len() > MAX_LINE_BYTES {
        return Err(bad(n, "line is over 16 KiB"));
    }
    let l: IndexLine = serde_json::from_str(raw).map_err(|e| bad(n, format!("not valid: {e}")))?;
    if l.provenance != "human" {
        return Err(bad(n, "provenance must be \"human\""));
    }
    check_rel_path(&l.path).map_err(|e| bad(n, e))?;
    if contains_secret(&l.text) {
        return Err(bad(n, "text matches a secret pattern"));
    }
    Ok(l)
}

/// Rejects the whole file at the first bad line. Returns the number of lines.
pub fn validate_index(bytes: &[u8]) -> PackResult<usize> {
    if bytes.len() > MAX_BYTES {
        return Err(PackError::Invalid(
            "knowledge/index.jsonl is over 8 MiB".into(),
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| PackError::Invalid("knowledge/index.jsonl is not UTF-8".into()))?;
    let mut n = 0;
    for raw in text.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        n += 1;
        if n > MAX_LINES {
            return Err(bad(n, "more than 20000 lines"));
        }
        check_line(n, raw)?;
    }
    Ok(n)
}

fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// AND of lowercase token prefixes, evaluated by streaming the file. Hits keep file order.
pub fn search_index(file: &Path, query: &str, limit: usize) -> PackResult<Vec<SearchHit>> {
    let want = tokens(query);
    if want.is_empty() {
        return Err(PackError::Invalid(
            "the query has no searchable words".into(),
        ));
    }
    let reader = BufReader::new(std::fs::File::open(file)?);
    let mut hits = Vec::new();
    for raw in reader.lines() {
        let raw = raw?;
        if raw.trim().is_empty() {
            continue;
        }
        let Ok(line) = serde_json::from_str::<IndexLine>(&raw) else {
            continue;
        };
        let have = tokens(&line.text);
        if want
            .iter()
            .all(|w| have.iter().any(|h| h.starts_with(w.as_str())))
        {
            hits.push(SearchHit {
                path: line.path,
                start_line: line.start_line,
                end_line: line.end_line,
                provenance: Provenance::Human,
                score: 1.0,
                snippet: line.text.chars().take(SNIPPET_CHARS).collect(),
            });
            if hits.len() >= limit {
                break;
            }
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> String {
        serde_json::json!({"path":"src/a.rs","start_line":1,"end_line":3,"provenance":"human","text":text}).to_string()
    }

    #[test]
    fn valid_files_pass_and_blank_lines_are_skipped() {
        let body = format!("{}\n\n{}\n", line("one"), line("two"));
        assert_eq!(validate_index(body.as_bytes()).unwrap(), 2);
    }

    #[test]
    fn each_bad_shape_names_its_line() {
        let ok = line("fine");
        let ai = ok.replace("human", "ai");
        let secret = line(&format!("key AKIA{}", "ABCDEFGHIJKLMNOP"));
        let abs = ok.replace("src/a.rs", "/etc/passwd");
        let up = ok.replace("src/a.rs", "../x");
        let huge = line(&"x".repeat(16 * 1024));
        for (bad_line, what) in [
            (ai, "provenance"),
            (secret, "secret"),
            (abs, "unsafe path"),
            (up, "unsafe path"),
            (huge, "16 KiB"),
            ("{not json".to_string(), "not valid"),
        ] {
            let body = format!("{ok}\n{bad_line}\n");
            let err = validate_index(body.as_bytes()).unwrap_err().to_string();
            assert!(
                err.contains("line 2") && err.contains(what),
                "{what}: {err}"
            );
        }
    }

    #[test]
    fn size_and_line_caps_apply() {
        let many = format!("{}\n", line("x")).repeat(MAX_LINES + 1);
        assert!(
            validate_index(many.as_bytes())
                .unwrap_err()
                .to_string()
                .contains("20000")
        );
        let exact = format!("{}\n", line("x")).repeat(MAX_LINES);
        assert_eq!(validate_index(exact.as_bytes()).unwrap(), MAX_LINES);
        assert!(validate_index(&vec![b' '; MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn search_matches_all_token_prefixes() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("index.jsonl");
        std::fs::write(
            &f,
            format!(
                "{}\n{}\n{}\n",
                line("Retry with backoff"),
                line("cache invalidation"),
                line("retry budget")
            ),
        )
        .unwrap();
        assert_eq!(search_index(&f, "retr BACK", 10).unwrap().len(), 1);
        assert!(search_index(&f, "retry cache", 10).unwrap().is_empty());
        assert_eq!(search_index(&f, "retry", 10).unwrap().len(), 2);
        assert_eq!(search_index(&f, "retry", 1).unwrap().len(), 1);
        assert!(search_index(&f, "!!", 10).is_err());
        assert_eq!(
            search_index(&f, "retry", 10).unwrap()[0].provenance,
            Provenance::Human
        );
    }
}
