//! Classifies chunks into outcomes and builds the audit counters.
use std::collections::HashMap;

use anvil_protocol::{AuditCounts, Basis, BasisCounts, ChunkOutcome, ChunkRecord, Provenance};

/// Stored chunk text is capped at this many characters.
pub const MAX_STORED_CHARS: usize = 4_000;

const DATA_EXTENSIONS: &[&str] = &[
    "json", "jsonl", "ndjson", "csv", "tsv", "lock", "svg", "map", "min.js", "min.css", "parquet",
    "sqlite", "xml",
];

/// A chunk before classification, with the per-file and per-chunk flags already computed.
#[derive(Debug, Clone)]
pub struct ChunkDraft {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub content_hash: String,
    /// `None` for synthetic chunks (binary or oversize files).
    pub text: Option<String>,
    pub provenance: Provenance,
    pub basis: Basis,
    pub secret: bool,
    pub data_file: bool,
    pub too_short: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AuditError {
    #[error("inconsistent audit input: {0}")]
    Inconsistent(String),
}

/// True when the file is a data file by extension, line length or digit density.
pub fn is_data_file(path: &str, text: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if DATA_EXTENSIONS
        .iter()
        .any(|e| name.ends_with(&format!(".{e}")))
    {
        return true;
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return false;
    }
    let chars: usize = lines.iter().map(|l| l.chars().count()).sum();
    if chars / lines.len() > 300 {
        return true;
    }
    if lines.len() >= 20 {
        let numeric = lines
            .iter()
            .filter(|l| {
                let t = l.trim();
                !t.is_empty()
                    && t.chars()
                        .all(|c| c.is_ascii_digit() || c.is_ascii_punctuation() || c == ' ')
            })
            .count();
        return numeric * 2 > lines.len();
    }
    false
}

/// Assigns exactly one outcome to every draft. Precedence:
/// `secret_removed`, `data_file`, `too_short`, `duplicate`, `ai_excluded`, `kept`.
/// Duplicates are grouped among the survivors only; the canonical member is the first human
/// one in (path, line) order, else the first member. Output is sorted by (path, start line).
pub fn classify(mut drafts: Vec<ChunkDraft>, include_ai: bool) -> Vec<ChunkRecord> {
    drafts.sort_by(|a, b| (&a.path, a.start_line).cmp(&(&b.path, b.start_line)));
    let mut canonical: HashMap<&str, usize> = HashMap::new();
    for (i, d) in drafts.iter().enumerate() {
        if d.secret || d.data_file || d.too_short {
            continue;
        }
        match canonical.get(d.content_hash.as_str()) {
            None => {
                canonical.insert(&d.content_hash, i);
            }
            Some(&c)
                if drafts[c].provenance == Provenance::Ai && d.provenance == Provenance::Human =>
            {
                canonical.insert(&d.content_hash, i);
            }
            Some(_) => {}
        }
    }
    drafts
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let outcome = if d.secret {
                ChunkOutcome::SecretRemoved
            } else if d.data_file {
                ChunkOutcome::DataFile
            } else if d.too_short {
                ChunkOutcome::TooShort
            } else if canonical.get(d.content_hash.as_str()) != Some(&i) {
                ChunkOutcome::Duplicate
            } else if !include_ai && d.provenance == Provenance::Ai {
                ChunkOutcome::AiExcluded
            } else {
                ChunkOutcome::Kept
            };
            let text = match (&d.text, outcome) {
                (Some(t), ChunkOutcome::Kept) => Some(t.chars().take(MAX_STORED_CHARS).collect()),
                _ => None,
            };
            let (provenance, basis) = if outcome == ChunkOutcome::SecretRemoved {
                (Provenance::Human, Basis::None)
            } else {
                (d.provenance, d.basis)
            };
            ChunkRecord {
                path: d.path.clone(),
                start_line: d.start_line,
                end_line: d.end_line,
                content_hash: d.content_hash.clone(),
                provenance,
                basis,
                outcome,
                text,
            }
        })
        .collect()
}

/// Counts the outcomes and checks the identities of REQ-P2-2.2. Returns `Err` instead of a
/// wrong report when the list is inconsistent.
pub fn build_report(records: &[ChunkRecord], include_ai: bool) -> Result<AuditCounts, AuditError> {
    let bad = |m: &str| Err(AuditError::Inconsistent(m.to_string()));
    let mut c = AuditCounts::default();
    let mut kept_hashes = std::collections::HashSet::new();
    for r in records {
        match r.outcome {
            ChunkOutcome::Kept => {
                c.kept += 1;
                if r.text.is_none() {
                    return bad("kept chunk without text");
                }
                if r.provenance == Provenance::Ai && !include_ai {
                    return bad("kept AI chunk although include_ai is off");
                }
                if !kept_hashes.insert(&r.content_hash) {
                    return bad("two kept chunks share a content hash");
                }
            }
            ChunkOutcome::Duplicate => c.duplicates_removed += 1,
            ChunkOutcome::TooShort => c.too_short_removed += 1,
            ChunkOutcome::DataFile => c.data_file_removed += 1,
            ChunkOutcome::SecretRemoved => c.secret_removed += 1,
            ChunkOutcome::AiExcluded => {
                c.ai_authored_excluded += 1;
                if include_ai || r.provenance != Provenance::Ai {
                    return bad("ai_excluded chunk that is not an excluded AI chunk");
                }
            }
        }
        if r.outcome != ChunkOutcome::Kept && r.text.is_some() {
            return bad("text stored on a chunk that was not kept");
        }
        if r.outcome == ChunkOutcome::SecretRemoved {
            continue;
        }
        match r.provenance {
            Provenance::Human => c.human_total += 1,
            Provenance::Ai => c.ai_authored_total += 1,
        }
        match r.basis {
            Basis::Ledger => c.basis.ledger += 1,
            Basis::Git => c.basis.git += 1,
            Basis::Mixed => c.basis.mixed += 1,
            Basis::None => c.basis.none += 1,
        }
    }
    c.chunks_total = records.len() as u64;
    let sum = c.kept
        + c.duplicates_removed
        + c.too_short_removed
        + c.data_file_removed
        + c.secret_removed
        + c.ai_authored_excluded;
    if sum != c.chunks_total {
        return bad("outcome counters do not sum to chunks_total");
    }
    let BasisCounts {
        ledger,
        git,
        mixed,
        none,
    } = c.basis;
    if c.human_total + c.ai_authored_total != c.chunks_total - c.secret_removed
        || ledger + git + mixed + none != c.chunks_total - c.secret_removed
        || c.ai_authored_excluded > c.ai_authored_total
    {
        return bad("label totals do not match the outcome counters");
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::content_hash;

    fn d(path: &str, line: u32, text: &str, prov: Provenance) -> ChunkDraft {
        ChunkDraft {
            path: path.into(),
            start_line: line,
            end_line: line,
            content_hash: content_hash(text),
            text: Some(text.into()),
            provenance: prov,
            basis: Basis::None,
            secret: false,
            data_file: false,
            too_short: false,
        }
    }

    fn outcomes(r: &[ChunkRecord]) -> Vec<ChunkOutcome> {
        r.iter().map(|c| c.outcome).collect()
    }

    #[test]
    fn whitespace_insensitive_duplicates_are_removed() {
        let r = classify(
            vec![
                d("a", 1, "one  two three", Provenance::Human),
                d("b", 1, "one two\nthree", Provenance::Human),
            ],
            false,
        );
        assert_eq!(outcomes(&r), [ChunkOutcome::Kept, ChunkOutcome::Duplicate]);
    }

    #[test]
    fn precedence_table() {
        let mut short_data = d("a", 1, "x", Provenance::Human);
        short_data.too_short = true;
        short_data.data_file = true;
        let mut secret_copy = d("b", 1, "same text", Provenance::Human);
        secret_copy.secret = true;
        let mut short_ai = d("c", 1, "y", Provenance::Ai);
        short_ai.too_short = true;
        let first = d("d", 1, "same text", Provenance::Human);
        let r = classify(vec![short_data, secret_copy, short_ai, first], false);
        assert_eq!(
            outcomes(&r),
            [
                ChunkOutcome::DataFile,
                ChunkOutcome::SecretRemoved,
                ChunkOutcome::TooShort,
                ChunkOutcome::Kept
            ]
        );
        assert!(r[1].text.is_none() && r[1].basis == Basis::None);
    }

    #[test]
    fn a_removed_first_member_never_swallows_the_content() {
        let mut data = d("a", 1, "shared body", Provenance::Human);
        data.data_file = true;
        let r = classify(
            vec![data, d("b", 1, "shared body", Provenance::Human)],
            false,
        );
        assert_eq!(outcomes(&r), [ChunkOutcome::DataFile, ChunkOutcome::Kept]);
    }

    #[test]
    fn the_human_copy_wins_over_the_ai_copy() {
        let r = classify(
            vec![
                d("a", 1, "shared body", Provenance::Ai),
                d("b", 1, "shared body", Provenance::Human),
            ],
            true,
        );
        assert_eq!(outcomes(&r), [ChunkOutcome::Duplicate, ChunkOutcome::Kept]);
        assert_eq!(r[1].provenance, Provenance::Human);
    }

    #[test]
    fn include_ai_keeps_ai_chunks() {
        let drafts = vec![
            d("a", 1, "ai text", Provenance::Ai),
            d("b", 1, "human text", Provenance::Human),
        ];
        let off = classify(drafts.clone(), false);
        assert_eq!(
            outcomes(&off),
            [ChunkOutcome::AiExcluded, ChunkOutcome::Kept]
        );
        let c = build_report(&off, false).unwrap();
        assert_eq!((c.ai_authored_excluded, c.ai_authored_total), (1, 1));
        let on = classify(drafts, true);
        assert_eq!(outcomes(&on), [ChunkOutcome::Kept, ChunkOutcome::Kept]);
        assert_eq!(build_report(&on, true).unwrap().ai_authored_excluded, 0);
    }

    #[test]
    fn stored_text_is_capped_and_only_for_kept() {
        let long = "w ".repeat(3_000);
        let r = classify(vec![d("a", 1, &long, Provenance::Human)], false);
        assert_eq!(
            r[0].text.as_ref().unwrap().chars().count(),
            MAX_STORED_CHARS
        );
    }

    /// Fixed-seed xorshift so the generated inputs are the same on every run.
    fn generated(seed: u64, n: usize) -> Vec<ChunkDraft> {
        let mut s = seed;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        (0..n)
            .map(|i| {
                let r = next();
                let prov = if r & 1 == 0 {
                    Provenance::Human
                } else {
                    Provenance::Ai
                };
                let mut x = d(
                    &format!("f{}", r % 5),
                    i as u32 + 1,
                    &format!("text {}", (r >> 8) % 9),
                    prov,
                );
                x.secret = (r >> 20) % 7 == 0;
                x.data_file = (r >> 24) % 6 == 0;
                x.too_short = (r >> 28) % 5 == 0;
                x.basis = [Basis::Ledger, Basis::Git, Basis::Mixed, Basis::None]
                    [((r >> 32) % 4) as usize];
                x
            })
            .collect()
    }

    #[test]
    fn identities_hold_on_generated_inputs_and_output_is_deterministic() {
        for seed in 1..=40u64 {
            for include_ai in [false, true] {
                let a = classify(generated(seed, 60), include_ai);
                let b = classify(generated(seed, 60), include_ai);
                assert_eq!(a, b);
                let c = build_report(&a, include_ai).unwrap();
                assert_eq!(
                    c.chunks_total,
                    c.kept
                        + c.duplicates_removed
                        + c.too_short_removed
                        + c.data_file_removed
                        + c.secret_removed
                        + c.ai_authored_excluded
                );
                assert_eq!(
                    c.human_total + c.ai_authored_total,
                    c.chunks_total - c.secret_removed
                );
                assert!(c.ai_authored_excluded <= c.ai_authored_total);
            }
        }
    }

    #[test]
    fn build_report_rejects_inconsistent_lists() {
        let mut r = classify(vec![d("a", 1, "alpha beta", Provenance::Human)], false);
        r[0].text = None;
        assert!(build_report(&r, false).is_err());
        let mut r = classify(vec![d("a", 1, "alpha beta", Provenance::Human)], false);
        r[0].outcome = ChunkOutcome::AiExcluded;
        r[0].text = None;
        assert!(build_report(&r, false).is_err());
        let r = classify(vec![d("a", 1, "alpha beta", Provenance::Human)], false);
        let two = vec![r[0].clone(), r[0].clone()];
        assert!(build_report(&two, false).is_err());
    }

    #[test]
    fn data_file_heuristics() {
        assert!(is_data_file("x/data.JSON", "{}"));
        assert!(is_data_file("app.min.js", "a"));
        assert!(!is_data_file("main.rs", "fn main() {}\n"));
        assert!(is_data_file("a.txt", &"x".repeat(400)));
        assert!(is_data_file("a.txt", &"1,2,3\n".repeat(30)));
        assert!(!is_data_file("a.txt", &"1,2,3\n".repeat(10)));
    }
}
