//! Prompt to task type, used for per-engine statistics and by the capability router.

use std::sync::LazyLock;

use anvil_protocol::TaskType;
use regex::Regex;

fn re(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("task type pattern")
}

/// Rules 2-8 of design section 8, in order. Rule 3a (the build-verb pre-check) sits between the
/// `Test` and `Debug` rows.
static RULES: LazyLock<Vec<(TaskType, Regex)>> = LazyLock::new(|| {
    vec![
        (
            TaskType::Refactor,
            re(r"\b(refactor(ing)?|rename|restructure|clean ?up)\b"),
        ),
        (
            TaskType::Test,
            re(r"\b(tests?|testing|specs?|coverage|assert(ion)?s?)\b"),
        ),
        (
            TaskType::Debug,
            re(r"\b(fix(es)?|bugs?|errors?|crash(es)?|stack ?trace|panic|failing|fails)\b"),
        ),
        (TaskType::Review, re(r"\b(review|audit|critique)\b")),
        (
            TaskType::Docs,
            re(r"\b(docs?|documentation|readme|comments?|explain)\b"),
        ),
        (
            TaskType::Research,
            re(r"\b(research|compare|investigate|find out)\b"),
        ),
        (
            TaskType::Code,
            re(r"\b(implement|add|create|build|write)\b"),
        ),
    ]
});

static BUILD_VERB_START: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(implement|add|create|build|write)\b"));
static FAILURE_WORD: LazyLock<Regex> =
    LazyLock::new(|| re(r"\b(fix|fixes|bug|bugs|crash|crashes|panic|failing|fails|stack trace)\b"));

/// Classifies a prompt. `has_image` always wins. The first matching rule decides, except that a
/// prompt starting with a build verb and naming no failure is `Code` even when it mentions
/// "error" ("Implement error handling for the parser").
pub fn classify_task(prompt: &str, has_image: bool) -> TaskType {
    if has_image {
        return TaskType::Multimodal;
    }
    let text = prompt.trim();
    let index = |t: TaskType| RULES.iter().position(|(k, _)| *k == t).unwrap_or(0);
    for (i, (kind, rx)) in RULES.iter().enumerate() {
        if i == index(TaskType::Debug)
            && BUILD_VERB_START.is_match(text)
            && !FAILURE_WORD.is_match(text)
        {
            return TaskType::Code;
        }
        if rx.is_match(text) {
            return *kind;
        }
    }
    TaskType::Other
}

#[cfg(test)]
mod tests {
    use super::*;
    use TaskType::*;

    #[test]
    fn table_of_prompts_per_type() {
        let table: &[(&str, TaskType)] = &[
            ("refactor the store module", Refactor),
            ("Rename this function and clean up the imports", Refactor),
            ("add unit tests for the parser", Test),
            ("raise coverage on the broker", Test),
            ("fix the crash on startup", Debug),
            ("the build fails with a panic", Debug),
            ("review this diff", Review),
            ("audit the auth flow", Review),
            ("update the README", Docs),
            ("explain how the router works", Docs),
            ("research vector databases", Research),
            ("compare sqlite and duckdb", Research),
            ("implement a retry loop", Code),
            ("create a new endpoint", Code),
            ("hello there", Other),
            ("", Other),
        ];
        for (prompt, want) in table {
            assert_eq!(classify_task(prompt, false), *want, "{prompt}");
        }
    }

    #[test]
    fn rule_order_and_the_build_verb_pre_check() {
        assert_eq!(classify_task("fix the failing test", false), Test);
        assert_eq!(classify_task("refactor and fix the test", false), Refactor);
        assert_eq!(
            classify_task("Implement error handling for the parser", false),
            Code
        );
        assert_eq!(classify_task("fix the error in the parser", false), Debug);
        assert_eq!(classify_task("add a fix for the crash", false), Debug);
        assert_eq!(classify_task("add a stack trace printer", false), Debug);
        // The pre-check precedes the docs rule, as in the design table.
        assert_eq!(classify_task("Create docs for the API", false), Code);
    }

    #[test]
    fn near_misses_resolve_to_other() {
        for p in [
            "latest", "docker", "address", "inspect", "contest", "prefix",
        ] {
            assert_eq!(classify_task(p, false), Other, "{p}");
        }
    }

    #[test]
    fn non_ascii_only_prompts_are_other_and_images_win() {
        assert_eq!(classify_task("sửa lỗi này giúp tôi", false), Other);
        assert_eq!(classify_task("修复这个错误", false), Other);
        assert_eq!(classify_task("fix the crash", true), Multimodal);
        assert_eq!(classify_task("", true), Multimodal);
    }
}
