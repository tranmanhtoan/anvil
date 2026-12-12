//! Keeps the history inside the model's context window.
//!
//! When the estimated size passes 80% of the window, old material is shrunk until it is under
//! 50%: first `<think>` blocks of older turns, then old tool outputs, and only if that is not
//! enough, whole old steps. The task message and the latest steps are never touched.
//!
//! Compacting rewrites old messages, so the server's KV prefix cache misses from the first
//! changed message on. The 80% → 50% gap makes that rare: one rewrite buys many steps.

use crate::repair::split_think;
use crate::wire::{Msg, ToolSpec};

const TRIGGER: f64 = 0.80;
const TARGET: f64 = 0.50;
/// Tool outputs of the latest steps stay whole.
const KEEP_RECENT_TOOL_OUTPUTS: usize = 4;
/// Outputs shorter than this are not worth eliding.
const MIN_ELIDE_CHARS: usize = 300;
const MARKER: &str = "[Earlier steps were removed to fit the context window. The task above and the latest steps are intact.]";

/// Token estimate for code and JSON, which tokenize worse than prose: about 3 characters each.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(3)
}

fn msg_tokens(m: &Msg) -> usize {
    match m {
        Msg::User(t) => estimate_tokens(t),
        Msg::Assistant { text, calls } => {
            estimate_tokens(text)
                + calls
                    .iter()
                    .map(|c| estimate_tokens(&c.name) + estimate_tokens(&c.args.to_string()))
                    .sum::<usize>()
        }
        Msg::Tool { content, .. } => estimate_tokens(content),
    }
}

pub fn history_tokens(history: &[Msg]) -> usize {
    history.iter().map(msg_tokens).sum()
}

/// Tokens of the part that is sent on every request: system prompt and tool schemas.
pub fn prefix_tokens(system: &str, tools: &[ToolSpec]) -> usize {
    estimate_tokens(system)
        + tools
            .iter()
            .map(|t| {
                estimate_tokens(&t.name)
                    + estimate_tokens(&t.description)
                    + estimate_tokens(&t.parameters.to_string())
            })
            .sum::<usize>()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compaction {
    pub tokens_before: usize,
    pub tokens_after: usize,
    pub elided_outputs: usize,
    pub dropped_steps: usize,
}

/// Shrinks `history` if `overhead + history` is over 80% of `window` tokens.
pub fn compact(history: &mut Vec<Msg>, overhead: usize, window: usize) -> Option<Compaction> {
    let total = |h: &[Msg]| overhead + history_tokens(h);
    let before = total(history);
    if (before as f64) <= window as f64 * TRIGGER {
        return None;
    }
    let target = (window as f64 * TARGET) as usize;
    let (mut elided, mut dropped) = (0, 0);

    // 1. Old reasoning: servers' chat templates drop it for earlier turns anyway.
    let last_assistant = history
        .iter()
        .rposition(|m| matches!(m, Msg::Assistant { .. }));
    for (i, m) in history.iter_mut().enumerate() {
        if let Msg::Assistant { text, .. } = m
            && Some(i) != last_assistant
            && text.contains("<think>")
        {
            *text = split_think(text).0;
        }
    }

    // 2. Old tool outputs, oldest first.
    if total(history) > target {
        let tool_positions: Vec<usize> = history
            .iter()
            .enumerate()
            .filter(|(_, m)| matches!(m, Msg::Tool { .. }))
            .map(|(i, _)| i)
            .collect();
        let old = tool_positions
            .len()
            .saturating_sub(KEEP_RECENT_TOOL_OUTPUTS);
        for &i in &tool_positions[..old] {
            if total(history) <= target {
                break;
            }
            if let Msg::Tool { content, .. } = &mut history[i]
                && content.chars().count() >= MIN_ELIDE_CHARS
            {
                *content = format!(
                    "[output elided to save context: {} characters. Run the tool again if you need it.]",
                    content.chars().count()
                );
                elided += 1;
            }
        }
    }

    // 3. Whole old steps (an assistant message and the tool results that follow it).
    while total(history) > target {
        let first = history
            .iter()
            .position(|m| matches!(m, Msg::Assistant { .. }));
        let last = history
            .iter()
            .rposition(|m| matches!(m, Msg::Assistant { .. }));
        let (Some(first), Some(last)) = (first, last) else {
            break;
        };
        if first == last {
            break; // only the latest step is left
        }
        let end = history[first + 1..]
            .iter()
            .position(|m| matches!(m, Msg::Assistant { .. }))
            .map_or(history.len(), |p| first + 1 + p);
        history.drain(first..end);
        dropped += 1;
        let has_marker = matches!(history.get(1), Some(Msg::User(t)) if t == MARKER);
        if !has_marker {
            history.insert(1, Msg::User(MARKER.to_string()));
        }
    }

    let after = total(history);
    (after < before).then_some(Compaction {
        tokens_before: before,
        tokens_after: after,
        elided_outputs: elided,
        dropped_steps: dropped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ToolCallRecord;
    use serde_json::json;

    fn step(i: usize, think: bool, output_chars: usize) -> [Msg; 2] {
        let text = if think {
            format!("<think>{}</think>doing {i}", "x".repeat(900))
        } else {
            format!("doing {i}")
        };
        [
            Msg::Assistant {
                text,
                calls: vec![ToolCallRecord {
                    id: format!("c{i}"),
                    name: "read_file".into(),
                    args: json!({"path": "a"}),
                }],
            },
            Msg::Tool {
                call_id: format!("c{i}"),
                name: "read_file".into(),
                content: "y".repeat(output_chars),
            },
        ]
    }

    fn history(steps: usize, think: bool, output_chars: usize) -> Vec<Msg> {
        let mut h = vec![Msg::User("the task".into())];
        for i in 0..steps {
            h.extend(step(i, think, output_chars));
        }
        h
    }

    /// Every tool result must follow an assistant message that issued its call.
    fn valid(h: &[Msg]) -> bool {
        let mut open: Vec<String> = Vec::new();
        for m in h {
            match m {
                Msg::Assistant { calls, .. } => open = calls.iter().map(|c| c.id.clone()).collect(),
                Msg::Tool { call_id, .. } => {
                    if !open.contains(call_id) {
                        return false;
                    }
                }
                Msg::User(_) => {}
            }
        }
        matches!(h.first(), Some(Msg::User(_)))
    }

    #[test]
    fn leaves_a_history_that_fits_alone() {
        let mut h = history(3, false, 100);
        let copy = h.clone();
        assert_eq!(compact(&mut h, 500, 10_000), None);
        assert_eq!(h, copy);
    }

    #[test]
    fn strips_old_thinking_but_keeps_the_latest_turn_whole() {
        let mut h = history(4, true, 10);
        let window = (history_tokens(&h) as f64 / 0.85) as usize; // just over the trigger
        let c = compact(&mut h, 0, window).expect("compacted");
        assert!(c.tokens_after < c.tokens_before);
        let texts: Vec<&str> = h
            .iter()
            .filter_map(|m| {
                if let Msg::Assistant { text, .. } = m {
                    Some(text.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert!(texts[..3].iter().all(|t| !t.contains("<think>")));
        assert!(texts[3].contains("<think>"));
    }

    #[test]
    fn elides_old_tool_outputs_but_keeps_the_last_four() {
        let mut h = history(10, false, 3_000);
        let window = history_tokens(&h) * 9 / 10;
        let c = compact(&mut h, 0, window).expect("compacted");
        assert!(c.elided_outputs > 0 && c.dropped_steps == 0, "{c:?}");
        let contents: Vec<&String> = h
            .iter()
            .filter_map(|m| {
                if let Msg::Tool { content, .. } = m {
                    Some(content)
                } else {
                    None
                }
            })
            .collect();
        assert!(contents[0].starts_with("[output elided"));
        assert!(
            contents[contents.len() - 4..]
                .iter()
                .all(|c| c.len() == 3_000)
        );
        assert!(valid(&h));
    }

    #[test]
    fn drops_whole_old_steps_as_a_last_resort_and_keeps_the_structure_valid() {
        let mut h = history(12, false, 3_000);
        let window = 3_000;
        let c = compact(&mut h, 0, window).expect("compacted");
        assert!(c.dropped_steps > 0);
        assert!(valid(&h));
        assert_eq!(h[0], Msg::User("the task".into()));
        assert_eq!(h[1], Msg::User(MARKER.to_string()));
        // The latest step survives intact.
        assert!(
            matches!(h.last(), Some(Msg::Tool { content, .. }) if content.len() == 3_000 || content.starts_with("[output"))
        );
        assert!(matches!(&h[h.len() - 2], Msg::Assistant { text, .. } if text == "doing 11"));
        // A second pass does not stack markers.
        let mut again = h.clone();
        again.extend(step(12, false, 3_000));
        again.extend(step(13, false, 3_000));
        let _ = compact(&mut again, 0, window);
        assert_eq!(
            again
                .iter()
                .filter(|m| matches!(m, Msg::User(t) if t == MARKER))
                .count(),
            1
        );
    }
}
