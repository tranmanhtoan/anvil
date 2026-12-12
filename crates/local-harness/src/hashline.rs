//! Hashline: every line shown to the model carries `<line>#<2 chars>| `, a short content hash.
//! Edits name their target by anchor (`12#QZ`). If the line changed since the model read it,
//! the hash no longer matches and the edit is refused, with a fresh window of lines.

use std::fmt::Write as _;

use serde::Deserialize;
use xxhash_rust::xxh3::xxh3_64;

const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const WINDOW: usize = 5;

/// Two base32 characters of the line's xxh3 hash (trailing `\r` ignored).
pub fn line_hash(line: &str) -> String {
    let h = xxh3_64(line.trim_end_matches('\r').as_bytes());
    let a = ALPHABET[(h & 31) as usize] as char;
    let b = ALPHABET[((h >> 5) & 31) as usize] as char;
    format!("{a}{b}")
}

struct Doc<'a> {
    lines: Vec<&'a str>,
    crlf: bool,
    trailing_newline: bool,
}

impl<'a> Doc<'a> {
    fn parse(content: &'a str) -> Self {
        let trailing_newline = content.ends_with('\n');
        let body = content.strip_suffix('\n').unwrap_or(content);
        let lines: Vec<&str> = if content.is_empty() {
            Vec::new()
        } else {
            body.split('\n')
                .map(|l| l.strip_suffix('\r').unwrap_or(l))
                .collect()
        };
        Self {
            lines,
            crlf: content.contains("\r\n"),
            trailing_newline,
        }
    }

    fn render(&self, lines: &[String]) -> String {
        let eol = if self.crlf { "\r\n" } else { "\n" };
        let mut out = lines.join(eol);
        if self.trailing_newline && !lines.is_empty() {
            out.push_str(eol);
        }
        out
    }
}

/// Lines `start..=end` (1-based, clamped) as `N#HH| text`, one per line.
pub fn annotate(content: &str, start: usize, end: Option<usize>) -> String {
    let doc = Doc::parse(content);
    let start = start.max(1);
    let end = end.unwrap_or(usize::MAX).min(doc.lines.len());
    let mut out = String::new();
    for n in start..=end {
        let line = doc.lines[n - 1];
        let _ = writeln!(out, "{n}#{}| {line}", line_hash(line));
    }
    out
}

#[derive(Debug, Clone, Deserialize)]
pub struct Edit {
    pub start_anchor: String,
    pub end_anchor: String,
    pub new_content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    #[error("bad anchor '{0}': expected `<line>#<2 letters>` as shown by read_file, e.g. `12#QZ`")]
    Malformed(String),
    #[error("edit range {0}..{1} is backwards")]
    Backwards(usize, usize),
    #[error("edits overlap at line {0}; merge them into one edit")]
    Overlap(usize),
    #[error(
        "stale anchor {anchor}: line {line} {what}. Nothing was changed. Current lines around it:\n{window}"
    )]
    Stale {
        anchor: String,
        line: usize,
        what: String,
        window: String,
    },
}

fn parse_anchor(raw: &str) -> Result<(usize, String), EditError> {
    let bad = || EditError::Malformed(raw.to_string());
    // Models often paste the whole `12#QZ| text` prefix; keep only the anchor.
    let token = raw.trim().split(['|', ' ']).next().unwrap_or("");
    let (n, h) = token.split_once('#').ok_or_else(bad)?;
    let line: usize = n.parse().map_err(|_| bad())?;
    let valid = h.len() == 2
        && h.bytes()
            .all(|b| ALPHABET.contains(&b.to_ascii_uppercase()));
    if line == 0 || !valid {
        return Err(bad());
    }
    Ok((line, h.to_ascii_uppercase()))
}

/// Drops `N#HH| ` prefixes the model copied into its replacement text.
fn strip_prefixes(new_content: &str) -> String {
    let prefixed = |l: &str| {
        l.split_once("| ")
            .is_some_and(|(a, _)| parse_anchor(a).is_ok() && a.contains('#'))
    };
    let non_empty: Vec<&str> = new_content.lines().filter(|l| !l.is_empty()).collect();
    if !non_empty.is_empty() && non_empty.iter().all(|l| prefixed(l)) {
        let kept: Vec<&str> = new_content
            .lines()
            .map(|l| l.split_once("| ").map_or(l, |(_, rest)| rest))
            .collect();
        let mut s = kept.join("\n");
        if new_content.ends_with('\n') {
            s.push('\n');
        }
        return s;
    }
    new_content.to_string()
}

fn window_around(doc: &Doc<'_>, line: usize) -> String {
    if doc.lines.is_empty() {
        return "(file is empty)".into();
    }
    let center = line.clamp(1, doc.lines.len());
    let from = center.saturating_sub(WINDOW).max(1);
    let to = (center + WINDOW).min(doc.lines.len());
    let mut out = String::new();
    for n in from..=to {
        let l = doc.lines[n - 1];
        let _ = writeln!(out, "{n}#{}| {l}", line_hash(l));
    }
    out.trim_end().to_string()
}

fn check(doc: &Doc<'_>, raw: &str) -> Result<usize, EditError> {
    let (line, hash) = parse_anchor(raw)?;
    let stale = |what: String| EditError::Stale {
        anchor: raw.trim().to_string(),
        line,
        what,
        window: window_around(doc, line),
    };
    match doc.lines.get(line - 1) {
        None => Err(stale(format!(
            "is past the end of the file ({} lines)",
            doc.lines.len()
        ))),
        Some(l) if line_hash(l) != hash => {
            Err(stale(format!("changed (its hash is now {})", line_hash(l))))
        }
        Some(_) => Ok(line),
    }
}

/// Applies every edit or none. Edits replace the lines `start..=end` with `new_content`
/// (empty text deletes them). To insert, repeat the neighbouring line in `new_content`.
pub fn apply_edits(content: &str, edits: &[Edit]) -> Result<String, EditError> {
    apply_edits_noted(content, edits).map(|(text, _)| text)
}

/// The leading whitespace of `line`.
fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// Small models often paste replacement code flush-left. When every replaced line is indented
/// by at least the first one's prefix and every new line has no indentation at all, that
/// prefix is added back. Anything with its own indentation is left exactly as written.
fn restored_indent<'a>(replaced: &[&'a str], new_lines: &[String]) -> Option<&'a str> {
    let prefix = indent_of(replaced.first()?);
    let flat = new_lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .all(|l| indent_of(l).is_empty());
    let nested = replaced
        .iter()
        .filter(|l| !l.trim().is_empty())
        .all(|l| l.starts_with(prefix));
    let any_new = new_lines.iter().any(|l| !l.trim().is_empty());
    (!prefix.is_empty() && flat && nested && any_new).then_some(prefix)
}

/// Like [`apply_edits`], plus notes about anything adjusted on the model's behalf.
pub fn apply_edits_noted(
    content: &str,
    edits: &[Edit],
) -> Result<(String, Vec<String>), EditError> {
    apply_edits_detailed(content, edits).map(|a| (a.text, a.notes))
}

/// The outcome of a successful edit call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    pub notes: Vec<String>,
    /// Where each edit landed in the new text: `(first_line, last_line)`, 1-based, top-down.
    /// A deletion has `last_line < first_line`.
    pub regions: Vec<(usize, usize)>,
}

/// Applies the edits and reports where they landed, so the caller can show the result.
pub fn apply_edits_detailed(content: &str, edits: &[Edit]) -> Result<Applied, EditError> {
    let mut notes = Vec::new();
    let mut new_lens: Vec<(usize, usize, usize)> = Vec::new(); // (start, old_len, new_len)
    let doc = Doc::parse(content);
    let mut ranges = Vec::with_capacity(edits.len());
    for (i, e) in edits.iter().enumerate() {
        let (s, t) = (check(&doc, &e.start_anchor)?, check(&doc, &e.end_anchor)?);
        if s > t {
            return Err(EditError::Backwards(s, t));
        }
        ranges.push((s, t, i));
    }
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        if pair[0].1 >= pair[1].0 {
            return Err(EditError::Overlap(pair[1].0));
        }
    }
    let mut lines: Vec<String> = doc.lines.iter().map(|l| (*l).to_string()).collect();
    for &(s, t, i) in ranges.iter().rev() {
        let text = strip_prefixes(&edits[i].new_content);
        let replacement: Vec<String> = if text.is_empty() {
            Vec::new()
        } else {
            text.strip_suffix('\n')
                .unwrap_or(&text)
                .split('\n')
                .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
                .collect()
        };
        let mut replacement = replacement;
        if let Some(prefix) = restored_indent(&doc.lines[s - 1..t], &replacement) {
            for l in replacement.iter_mut().filter(|l| !l.trim().is_empty()) {
                l.insert_str(0, prefix);
            }
            notes.push(format!(
                "The new text for line {s} had no indentation, so it was indented by {} to match the lines it replaced. If column 0 was intended, edit it again.",
                if prefix.contains('\t') { format!("{} tab(s)", prefix.len()) } else { format!("{} space(s)", prefix.len()) }
            ));
        }
        new_lens.push((s, t - s + 1, replacement.len()));
        lines.splice(s - 1..t, replacement);
    }
    notes.reverse(); // edits were applied bottom-up; report top-down
    // Positions in the new text: every edit above shifts the ones below it.
    new_lens.reverse();
    let mut shift: isize = 0;
    let regions = new_lens
        .iter()
        .map(|&(start, old_len, new_len)| {
            let first = (start as isize + shift) as usize;
            shift += new_len as isize - old_len as isize;
            (first, (first + new_len).wrapping_sub(1))
        })
        .collect();
    Ok(Applied {
        text: doc.render(&lines),
        notes,
        regions,
    })
}

/// The edited regions with `context` lines around them, annotated like `read_file`, so a
/// model sees what its edit actually produced (a dropped `def` line shows up at once).
pub fn show_regions(
    text: &str,
    regions: &[(usize, usize)],
    context: usize,
    max_lines: usize,
) -> String {
    let total = text.lines().count();
    let mut out = String::new();
    let mut shown = 0;
    for &(first, last) in regions {
        let from = first.saturating_sub(context).max(1);
        let to = (last.max(first.saturating_sub(1)) + context).min(total);
        if from > to || shown >= max_lines {
            continue;
        }
        let to = to.min(from + (max_lines - shown) - 1);
        out.push_str(&annotate(text, from, Some(to)));
        shown += to - from + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(start: &str, end: &str, new: &str) -> Edit {
        Edit {
            start_anchor: start.into(),
            end_anchor: end.into(),
            new_content: new.into(),
        }
    }

    fn anchor(content: &str, line: usize) -> String {
        let l = Doc::parse(content).lines[line - 1];
        format!("{line}#{}", line_hash(l))
    }

    #[test]
    fn annotate_prefixes_each_line_with_number_and_hash() {
        let out = annotate("alpha\nbeta\n", 1, None);
        let lines: Vec<_> = out.lines().collect();
        assert_eq!(lines[0], format!("1#{}| alpha", line_hash("alpha")));
        assert_eq!(lines[1], format!("2#{}| beta", line_hash("beta")));
        assert_eq!(annotate("a\nb\nc\n", 2, Some(2)).lines().count(), 1);
        assert_eq!(line_hash("x"), line_hash("x\r"));
        assert_eq!(line_hash("x").len(), 2);
    }

    #[test]
    fn replaces_deletes_and_inserts_bottom_up() {
        let src = "a\nb\nc\nd\n";
        let out = apply_edits(
            src,
            &[
                edit(&anchor(src, 2), &anchor(src, 3), "B\nB2\nB3"),
                edit(&anchor(src, 1), &anchor(src, 1), "a\nnew"),
            ],
        )
        .unwrap();
        assert_eq!(out, "a\nnew\nB\nB2\nB3\nd\n");
        let out = apply_edits(src, &[edit(&anchor(src, 4), &anchor(src, 4), "")]).unwrap();
        assert_eq!(out, "a\nb\nc\n");
    }

    #[test]
    fn stale_anchor_is_rejected_with_a_fresh_window_and_changes_nothing() {
        let before = (1..=20).map(|i| format!("line {i}\n")).collect::<String>();
        let a = anchor(&before, 10);
        let after = before.replace("line 10\n", "line TEN\n");
        let err = apply_edits(&after, &[edit(&a, &a, "x")]).unwrap_err();
        let EditError::Stale { line, window, .. } = &err else {
            panic!("{err:?}")
        };
        assert_eq!(*line, 10);
        assert!(
            window.starts_with("5#") && window.ends_with("| line 15"),
            "{window}"
        );
        assert!(window.contains("| line TEN"));
        assert_eq!(window.lines().count(), 11);
        // A second valid edit in the same call must not be applied either.
        let ok = anchor(&after, 1);
        assert!(apply_edits(&after, &[edit(&ok, &ok, "y"), edit(&a, &a, "x")]).is_err());
    }

    #[test]
    fn rejects_overlap_backwards_and_malformed() {
        let src = "a\nb\nc\n";
        let (a1, a2, a3) = (anchor(src, 1), anchor(src, 2), anchor(src, 3));
        assert!(matches!(
            apply_edits(src, &[edit(&a1, &a2, "x"), edit(&a2, &a3, "y")]),
            Err(EditError::Overlap(2))
        ));
        assert!(matches!(
            apply_edits(src, &[edit(&a3, &a1, "x")]),
            Err(EditError::Backwards(3, 1))
        ));
        assert!(matches!(
            apply_edits(src, &[edit("nope", &a1, "x")]),
            Err(EditError::Malformed(_))
        ));
        assert!(matches!(
            apply_edits(src, &[edit("99#AA", "99#AA", "x")]),
            Err(EditError::Stale { .. })
        ));
    }

    #[test]
    fn preserves_crlf_and_missing_trailing_newline() {
        let src = "a\r\nb\r\nc";
        let out = apply_edits(src, &[edit(&anchor(src, 2), &anchor(src, 2), "B1\nB2")]).unwrap();
        assert_eq!(out, "a\r\nB1\r\nB2\r\nc");
    }

    #[test]
    fn tolerates_pasted_prefixes_in_anchors_and_new_content() {
        let src = "fn a() {}\nfn b() {}\n";
        let full = format!("{}| fn a() {{}}", anchor(src, 1));
        let new = format!("1#{}| fn a2() {{}}", line_hash("fn a2() {}"));
        assert_eq!(
            apply_edits(src, &[edit(&full, &anchor(src, 1), &new)]).unwrap(),
            "fn a2() {}\nfn b() {}\n"
        );
    }

    #[test]
    fn flush_left_replacement_gets_the_indentation_of_the_lines_it_replaces() {
        let src = "def f():\n    a = 1\n    return a\n";
        let (out, notes) = apply_edits_noted(
            src,
            &[edit(&anchor(src, 2), &anchor(src, 3), "b = 2\n\nreturn b")],
        )
        .unwrap();
        assert_eq!(out, "def f():\n    b = 2\n\n    return b\n");
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("line 2") && notes[0].contains("4 space(s)"),
            "{notes:?}"
        );
    }

    #[test]
    fn tabs_are_restored_as_tabs() {
        let src = "fn f() {\n\tx();\n}\n";
        let (out, _) =
            apply_edits_noted(src, &[edit(&anchor(src, 2), &anchor(src, 2), "y();")]).unwrap();
        assert_eq!(out, "fn f() {\n\ty();\n}\n");
    }

    #[test]
    fn indentation_the_model_wrote_is_never_touched() {
        let src = "def f():\n    a = 1\n";
        // Already indented (even by a different amount): kept as given.
        let (out, notes) =
            apply_edits_noted(src, &[edit(&anchor(src, 2), &anchor(src, 2), "  a = 2")]).unwrap();
        assert_eq!(out, "def f():\n  a = 2\n");
        assert!(notes.is_empty());
        // Mixed: one flush-left line and one indented line means the model chose the layout.
        let (out, notes) = apply_edits_noted(
            src,
            &[edit(&anchor(src, 2), &anchor(src, 2), "if x:\n    a = 2")],
        )
        .unwrap();
        assert_eq!(out, "def f():\nif x:\n    a = 2\n");
        assert!(notes.is_empty());
    }

    #[test]
    fn a_range_that_includes_a_top_level_line_is_not_reindented() {
        let src = "x = 1\n    y = 2\n";
        let (out, notes) =
            apply_edits_noted(src, &[edit(&anchor(src, 1), &anchor(src, 2), "z = 3")]).unwrap();
        assert_eq!(out, "z = 3\n");
        assert!(notes.is_empty());
        // And a top-level first line has nothing to restore.
        let src = "a = 1\nb = 2\n";
        assert!(
            apply_edits_noted(src, &[edit(&anchor(src, 2), &anchor(src, 2), "c = 3")])
                .unwrap()
                .1
                .is_empty()
        );
    }

    #[test]
    fn deleting_lines_adds_nothing() {
        let src = "def f():\n    a = 1\n";
        let (out, notes) =
            apply_edits_noted(src, &[edit(&anchor(src, 2), &anchor(src, 2), "")]).unwrap();
        assert_eq!(out, "def f():\n");
        assert!(notes.is_empty());
    }

    #[test]
    fn regions_follow_edits_that_move_later_ones() {
        let src = "a\nb\nc\nd\ne\nf\n";
        let applied = apply_edits_detailed(
            src,
            &[
                edit(&anchor(src, 2), &anchor(src, 2), "b1\nb2\nb3"), // +2 lines
                edit(&anchor(src, 5), &anchor(src, 5), "E"),
                edit(&anchor(src, 6), &anchor(src, 6), ""), // deletion
            ],
        )
        .unwrap();
        assert_eq!(applied.text, "a\nb1\nb2\nb3\nc\nd\nE\n");
        assert_eq!(applied.regions, vec![(2, 4), (7, 7), (8, 7)]);
    }

    #[test]
    fn show_regions_exposes_what_the_edit_left_behind() {
        let src = "def add(a, b):\n    return a - b\n\n\ndef mul(a, b):\n    return a * b\n";
        // The classic mistake: the range included the `def` line.
        let applied = apply_edits_detailed(
            src,
            &[edit(&anchor(src, 1), &anchor(src, 3), "    return a + b")],
        )
        .unwrap();
        let shown = show_regions(&applied.text, &applied.regions, 2, 40);
        assert!(shown.contains("| def mul(a, b):"), "{shown}");
        assert!(
            shown
                .lines()
                .next()
                .unwrap()
                .ends_with("|     return a + b"),
            "{shown}"
        );
        assert!(!shown.contains("def add"));
        // Capped.
        assert_eq!(
            show_regions(&applied.text, &applied.regions, 2, 2)
                .lines()
                .count(),
            2
        );
    }
}
