//! Splits text into chunks and hashes them.
use sha2::{Digest, Sha256};

/// A run of whole lines. `start_line` and `end_line` are 1-based and inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawChunk {
    pub start_line: u32,
    pub end_line: u32,
    pub text: String,
}

/// `text` with every whitespace run collapsed to one space and the ends trimmed.
pub fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// SHA-256 hex of the normalized text, so copies that differ only in whitespace match.
pub fn content_hash(text: &str) -> String {
    let digest = Sha256::digest(normalize(text).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Splits on blank lines into paragraphs, then greedily merges adjacent paragraphs while the
/// merged text stays within `max_chars`. A paragraph longer than the limit is split at line
/// boundaries (a single line longer than the limit becomes its own chunk). Blank-only input
/// yields no chunks.
pub fn chunk_text(text: &str, max_chars: usize) -> Vec<RawChunk> {
    let lines: Vec<&str> = text.lines().collect();
    let widths: Vec<usize> = lines.iter().map(|l| l.chars().count()).collect();
    // Characters of lines[s..=e] joined with '\n'.
    let span_len = |s: usize, e: usize| widths[s..=e].iter().sum::<usize>() + (e - s);
    let make = |s: usize, e: usize| RawChunk {
        start_line: s as u32 + 1,
        end_line: e as u32 + 1,
        text: lines[s..=e].join("\n"),
    };

    let mut paragraphs = Vec::new();
    let mut start = None;
    for (i, line) in lines.iter().enumerate() {
        match (line.trim().is_empty(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                paragraphs.push((s, i - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        paragraphs.push((s, lines.len() - 1));
    }

    let mut out = Vec::new();
    let mut current: Option<(usize, usize)> = None;
    for (ps, pe) in paragraphs {
        if let Some((s, _)) = current
            && span_len(s, pe) <= max_chars
        {
            current = Some((s, pe));
            continue;
        }
        if let Some((s, e)) = current.take() {
            out.push(make(s, e));
        }
        if span_len(ps, pe) <= max_chars {
            current = Some((ps, pe));
            continue;
        }
        let mut s = ps;
        for i in ps..=pe {
            if i > s && span_len(s, i) > max_chars {
                out.push(make(s, i - 1));
                s = i;
            }
        }
        out.push(make(s, pe));
    }
    if let Some((s, e)) = current {
        out.push(make(s, e));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(text: &str, max: usize) -> Vec<(u32, u32)> {
        chunk_text(text, max)
            .iter()
            .map(|c| (c.start_line, c.end_line))
            .collect()
    }

    #[test]
    fn paragraphs_merge_until_the_limit() {
        let text = "aaaa\nbbbb\n\ncccc\n\ndddd\n";
        // "aaaa\nbbbb\n\ncccc" is 15 chars; "cccc\n\ndddd" is 10.
        assert_eq!(spans(text, 15), [(1, 4), (6, 6)]);
        assert_eq!(spans(text, 14), [(1, 2), (4, 6)]);
        assert_eq!(spans(text, 100), [(1, 6)]);
        assert_eq!(chunk_text(text, 15)[0].text, "aaaa\nbbbb\n\ncccc");
    }

    #[test]
    fn an_oversize_paragraph_splits_at_line_boundaries() {
        let text = "aaaa\nbbbb\ncccc\ndddd\n";
        assert_eq!(spans(text, 9), [(1, 2), (3, 4)]);
        assert_eq!(spans(text, 14), [(1, 3), (4, 4)]);
        // One line longer than the limit stays whole.
        assert_eq!(spans("aaaaaaaaaa\nb\n", 5), [(1, 1), (2, 2)]);
    }

    #[test]
    fn blank_input_has_no_chunks() {
        assert!(chunk_text("", 100).is_empty());
        assert!(chunk_text("\n  \n\t\n", 100).is_empty());
    }

    #[test]
    fn a_short_paragraph_after_an_oversize_one_starts_a_new_chunk() {
        let text = "aaaa\nbbbb\ncccc\n\nz\n";
        assert_eq!(spans(text, 9), [(1, 2), (3, 3), (5, 5)]);
    }

    #[test]
    fn hash_ignores_whitespace_but_not_words() {
        assert_eq!(content_hash("a  b\n c"), content_hash(" a b c "));
        assert_ne!(content_hash("a b c"), content_hash("a b d"));
        assert_eq!(content_hash("").len(), 64);
    }
}
