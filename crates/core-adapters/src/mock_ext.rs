//! Test seam for the mock engine: engine-scoped failure and quota directives.
//!
//! Grammar (first match on the prompt after `strip_handoff_preamble`):
//! - `fail[<id>(,<id>)*]:<message>` and `quota[<id>(,<id>)*]:<percent>` fire only when the
//!   running engine id is listed;
//! - `fail:<message>` and `quota:<percent>` fire on every engine, but only when the prompt had no
//!   handoff preamble, so an unscoped directive never fires on a failover child.
//!
//! The message runs to the end of the first line.

use anvil_protocol::preamble::strip_handoff_preamble;

use crate::QuotaWindow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Directive {
    Fail(String),
    Quota(u32),
}

/// The prompt without a handoff preamble, plus whether one was removed.
pub(crate) fn effective_prompt(prompt: &str) -> (&str, bool) {
    let stripped = strip_handoff_preamble(prompt);
    (stripped, stripped.len() != prompt.len())
}

pub(crate) fn parse_directive(prompt: &str, engine_id: &str) -> Option<Directive> {
    let (rest, had_preamble) = effective_prompt(prompt);
    let rest = rest.trim_start();
    let (kind, after) = match rest.strip_prefix("fail") {
        Some(a) => ("fail", a),
        None => ("quota", rest.strip_prefix("quota")?),
    };
    let arg = if let Some(scoped) = after.strip_prefix('[') {
        let (ids, tail) = scoped.split_once("]:")?;
        if ids.is_empty() || ids.contains(char::is_whitespace) {
            return None;
        }
        if !ids.split(',').any(|id| id == engine_id) {
            return None;
        }
        tail
    } else {
        if had_preamble {
            return None;
        }
        after.strip_prefix(':')?
    };
    let line = arg.lines().next().unwrap_or("").trim();
    match kind {
        "fail" => Some(Directive::Fail(line.to_string())),
        _ => line.parse::<u32>().ok().map(Directive::Quota),
    }
}

/// The window a `quota` directive reports: resets one hour after `now` (unix seconds).
pub(crate) fn quota_window(percent: u32, now: i64) -> QuotaWindow {
    QuotaWindow {
        label: "mock".to_string(),
        used_percent: percent,
        resets_at: Some(now + 3600),
        window_mins: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRE: &str =
        "[handoff] engine a hit quota. Continue the task below from the checkpoint.\n\n";

    #[test]
    fn unscoped_directives_fire_on_every_engine() {
        assert_eq!(
            parse_directive("fail:HTTP 429 rate limit\nmore", "mock-a"),
            Some(Directive::Fail("HTTP 429 rate limit".into()))
        );
        assert_eq!(
            parse_directive("quota:100", "x"),
            Some(Directive::Quota(100))
        );
        assert_eq!(parse_directive("quota:abc", "x"), None);
        assert_eq!(parse_directive("hello fail:x", "x"), None);
    }

    #[test]
    fn scoped_directives_fire_only_on_listed_engines() {
        assert_eq!(
            parse_directive("fail[mock-a]:x", "mock-a"),
            Some(Directive::Fail("x".into()))
        );
        assert_eq!(parse_directive("fail[mock-a]:x", "mock-b"), None);
        assert_eq!(
            parse_directive("fail[mock-a,mock-b]:x", "mock-b"),
            Some(Directive::Fail("x".into()))
        );
        assert_eq!(
            parse_directive("quota[mock-a]:150", "mock-a"),
            Some(Directive::Quota(150))
        );
        assert_eq!(parse_directive("fail[]:x", "mock-a"), None);
        assert_eq!(parse_directive("fail[mock-a, mock-b]:x", "mock-a"), None);
    }

    #[test]
    fn scoped_directive_fires_on_a_child_after_the_preamble_but_unscoped_does_not() {
        let scoped = format!("{PRE}fail[mock-a,mock-b]:x");
        assert_eq!(
            parse_directive(&scoped, "mock-b"),
            Some(Directive::Fail("x".into()))
        );
        assert_eq!(
            parse_directive(&format!("{PRE}fail[mock-a]:x"), "mock-b"),
            None
        );
        assert_eq!(parse_directive(&format!("{PRE}fail:x"), "mock-b"), None);
        assert_eq!(parse_directive(&format!("{PRE}quota:100"), "mock-b"), None);
    }

    #[test]
    fn quota_window_resets_an_hour_later() {
        let w = quota_window(150, 1000);
        assert_eq!(
            (w.used_percent, w.resets_at, w.label.as_str()),
            (150, Some(4600), "mock")
        );
    }
}

#[cfg(test)]
mod run_tests {
    use anvil_protocol::AutonomyTier;

    use crate::{AdapterError, EngineAdapter, MockReplayAdapter, TurnInput, TurnOutput};

    async fn run(engine: &str, prompt: &str) -> Result<TurnOutput, AdapterError> {
        let dir = tempfile::tempdir().unwrap();
        MockReplayAdapter::new(engine)
            .run_turn(TurnInput {
                session_id: "s".into(),
                worktree_path: dir.path().to_path_buf(),
                prompt: prompt.into(),
                autonomy_tier: AutonomyTier::Low,
                mcp_url: None,
                mcp_servers: Vec::new(),
            })
            .await
    }

    #[test]
    fn the_default_adapter_is_called_mock_and_new_uses_the_given_id() {
        assert_eq!(MockReplayAdapter::default().id(), "mock");
        assert_eq!(MockReplayAdapter::new("mock-a").id(), "mock-a");
    }

    #[tokio::test]
    async fn fail_returns_an_execution_error_with_the_message() {
        let err = run("mock", "fail:boom").await.unwrap_err();
        assert!(matches!(err, AdapterError::Execution(ref m) if m == "boom"));
    }

    #[tokio::test]
    async fn quota_reports_a_window_and_otherwise_echoes() {
        let out = run("mock", "quota:100").await.unwrap();
        assert_eq!(out.quota.len(), 1);
        assert_eq!(out.quota[0].used_percent, 100);
        assert!(out.quota[0].resets_at.is_some());
        assert_eq!(out.events.len(), 1);
        let clamped = run("mock-a", "quota[mock-a]:150").await.unwrap();
        assert_eq!(clamped.quota[0].used_percent, 150);
    }

    #[tokio::test]
    async fn scoped_fail_hits_only_the_listed_engine_and_survives_the_preamble() {
        assert!(run("mock-a", "fail[mock-a]:x").await.is_err());
        assert!(run("mock-b", "fail[mock-a]:x").await.is_ok());
        let child = "[handoff] engine mock-a hit quota.\n\nfail[mock-a,mock-b]:x";
        assert!(run("mock-b", child).await.is_err());
        let unscoped = "[handoff] engine mock-a hit quota.\n\nfail:x";
        assert!(run("mock-b", unscoped).await.is_ok());
    }

    #[tokio::test]
    async fn write_and_delete_still_work_and_unknown_text_echoes() {
        let dir = tempfile::tempdir().unwrap();
        let adapter = MockReplayAdapter::default();
        let input = |prompt: &str| TurnInput {
            session_id: "s".into(),
            worktree_path: dir.path().to_path_buf(),
            prompt: prompt.into(),
            autonomy_tier: AutonomyTier::Low,
            mcp_url: None,
            mcp_servers: Vec::new(),
        };
        adapter.run_turn(input("write:a.txt:hi")).await.unwrap();
        assert!(dir.path().join("a.txt").exists());
        adapter.run_turn(input("delete:a.txt")).await.unwrap();
        assert!(!dir.path().join("a.txt").exists());
        let echo = adapter.run_turn(input("just words")).await.unwrap();
        assert_eq!(echo.events.len(), 1);
        assert!(echo.quota.is_empty());
    }
}
