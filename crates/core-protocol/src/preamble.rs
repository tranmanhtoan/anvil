//! The one-line preamble a failover adds in front of the user's original prompt.

const MARKER: &str = "[handoff] ";

/// Builds the preamble for a failover hop. The prompt that follows is always the user's original
/// prompt, so a hop adds exactly one preamble.
pub fn handoff_preamble(from_engine: &str, class: &str) -> String {
    format!(
        "{MARKER}engine {from_engine} hit {class}. Continue the task below from the checkpoint.\n\n"
    )
}

/// Removes a leading `[handoff] ` line up to and including the first blank line (`\n\n`).
/// Returns the input unchanged when it does not start with the marker or has no blank line.
pub fn strip_handoff_preamble(prompt: &str) -> &str {
    if !prompt.starts_with(MARKER) {
        return prompt;
    }
    match prompt.find("\n\n") {
        Some(i) => &prompt[i + 2..],
        None => prompt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_exactly_one_leading_preamble() {
        assert_eq!(strip_handoff_preamble("fix it"), "fix it");
        assert_eq!(strip_handoff_preamble("[handoff] x\n\nfix it"), "fix it");
        assert_eq!(strip_handoff_preamble("[handoff] x\n\n"), "");
        assert_eq!(
            strip_handoff_preamble("[handoff] x\n\n[handoff] y\n\nz"),
            "[handoff] y\n\nz"
        );
    }

    #[test]
    fn leaves_inputs_without_a_blank_line_or_a_leading_marker_alone() {
        assert_eq!(
            strip_handoff_preamble("[handoff] x\nfix it"),
            "[handoff] x\nfix it"
        );
        assert_eq!(strip_handoff_preamble("[handoff] x"), "[handoff] x");
        assert_eq!(
            strip_handoff_preamble("please read [handoff] x\n\nnotes"),
            "please read [handoff] x\n\nnotes"
        );
        assert_eq!(
            strip_handoff_preamble(" [handoff] x\n\ny"),
            " [handoff] x\n\ny"
        );
    }

    #[test]
    fn built_preamble_is_stripped_back_to_the_prompt() {
        let p = format!("{}write:a.txt:hi", handoff_preamble("kiro", "quota"));
        assert!(p.starts_with("[handoff] engine kiro hit quota."));
        assert_eq!(strip_handoff_preamble(&p), "write:a.txt:hi");
    }
}
