//! Tool-output trimmer: shrinks compiler, test and grep output before it enters the history.
//!
//! Steps, in order: strip ANSI and `\r`, cut very long lines, collapse blank runs and
//! consecutive repeats, drop stack-frame lines already seen, then cap the line count keeping
//! the head and the tail (where errors and summaries usually are).

use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct TrimOptions {
    pub max_lines: usize,
    pub max_line_chars: usize,
}

impl Default for TrimOptions {
    fn default() -> Self {
        Self {
            max_lines: 200,
            max_line_chars: 400,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trimmed {
    pub text: String,
    pub original_lines: usize,
    /// Repeated stack-frame lines dropped.
    pub dropped_frames: usize,
    /// Lines cut by the line cap.
    pub omitted_lines: usize,
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

/// Key of a stack-frame line (`at ...`, `File "..."`, `12: path::fn`), else `None`.
fn frame_key(line: &str) -> Option<&str> {
    let t = line.trim();
    if t.starts_with("at ") || t.starts_with("File \"") {
        return Some(t);
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && t[digits..].starts_with(": ") {
        return Some(t[digits + 2..].trim_start());
    }
    None
}

fn clip(line: &str, max: usize) -> String {
    let total = line.chars().count();
    if total <= max {
        return line.to_string();
    }
    let head: String = line.chars().take(max).collect();
    format!("{head}... [+{} chars]", total - max)
}

pub fn trim_output(raw: &str, opts: &TrimOptions) -> Trimmed {
    let clean = strip_ansi(raw);
    let original_lines = clean.lines().count();

    let mut kept: Vec<String> = Vec::new();
    let mut seen_frames: HashSet<String> = HashSet::new();
    let mut dropped_frames = 0;
    let mut repeats = 0usize;
    let mut last: Option<String> = None;
    let flush = |kept: &mut Vec<String>, repeats: &mut usize| {
        if *repeats > 0 {
            kept.push(format!(
                "  [previous line repeated {} more times]",
                *repeats
            ));
            *repeats = 0;
        }
    };
    for line in clean.lines() {
        let line = clip(line.trim_end(), opts.max_line_chars);
        if line.is_empty() && matches!(last.as_deref(), Some("") | None) {
            continue;
        }
        if last.as_deref() == Some(line.as_str()) && !line.is_empty() {
            repeats += 1;
            continue;
        }
        flush(&mut kept, &mut repeats);
        if let Some(key) = frame_key(&line) {
            if !seen_frames.insert(key.to_string()) {
                dropped_frames += 1;
                continue;
            }
        }
        last = Some(line.clone());
        kept.push(line);
    }
    flush(&mut kept, &mut repeats);
    while kept.last().is_some_and(String::is_empty) {
        kept.pop();
    }

    let mut omitted_lines = 0;
    if kept.len() > opts.max_lines && opts.max_lines >= 3 {
        let head = (opts.max_lines - 1) * 2 / 3;
        let tail = opts.max_lines - 1 - head;
        omitted_lines = kept.len() - head - tail;
        let tail_lines = kept.split_off(kept.len() - tail);
        kept.truncate(head);
        kept.push(format!("... [{omitted_lines} lines omitted] ..."));
        kept.extend(tail_lines);
    }
    if dropped_frames > 0 {
        kept.push(format!(
            "[trimmed: {dropped_frames} repeated stack-frame lines dropped]"
        ));
    }
    Trimmed {
        text: kept.join("\n"),
        original_lines,
        dropped_frames,
        omitted_lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_and_collapses_consecutive_repeats() {
        let raw = "\u{1b}[31merror\u{1b}[0m: boom\r\nretrying\nretrying\nretrying\nretrying\n\n\n\ndone\n";
        let t = trim_output(raw, &TrimOptions::default());
        assert_eq!(
            t.text,
            "error: boom\nretrying\n  [previous line repeated 3 more times]\n\ndone"
        );
    }

    #[test]
    fn repeated_stack_frames_are_dropped_once_seen() {
        let raw = "thread panicked\n   0: app::run\n             at src/app.rs:10\n   1: app::main\n             at src/main.rs:3\nnext failure\n   0: app::run\n             at src/app.rs:10\n   1: app::other\n             at src/other.rs:7\n";
        let t = trim_output(raw, &TrimOptions::default());
        assert_eq!(t.dropped_frames, 2);
        assert_eq!(t.text.matches("app::run").count(), 1);
        assert!(t.text.contains("app::other") && t.text.contains("src/other.rs:7"));
        assert!(
            t.text
                .ends_with("[trimmed: 2 repeated stack-frame lines dropped]")
        );
    }

    #[test]
    fn long_output_keeps_head_and_tail() {
        let raw: String = (1..=1000).map(|i| format!("line {i}\n")).collect();
        let t = trim_output(
            &raw,
            &TrimOptions {
                max_lines: 30,
                max_line_chars: 400,
            },
        );
        let lines: Vec<_> = t.text.lines().collect();
        assert_eq!(lines.len(), 30);
        assert_eq!(lines[0], "line 1");
        assert_eq!(lines[29], "line 1000");
        assert_eq!(t.omitted_lines, 971);
        assert!(t.text.contains("... [971 lines omitted] ..."));
        assert_eq!(t.original_lines, 1000);
    }

    #[test]
    fn huge_single_line_is_clipped() {
        let raw = "x".repeat(10_000);
        let t = trim_output(
            &raw,
            &TrimOptions {
                max_lines: 10,
                max_line_chars: 50,
            },
        );
        assert_eq!(t.text, format!("{}... [+9950 chars]", "x".repeat(50)));
    }

    #[test]
    fn short_clean_output_is_unchanged() {
        let raw = "ok\nall good";
        assert_eq!(trim_output(raw, &TrimOptions::default()).text, raw);
    }
}
