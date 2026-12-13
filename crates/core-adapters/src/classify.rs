//! Failure classification for failover (design section 3.2). Pure: no clock, no I/O.

use std::sync::LazyLock;

use anvil_protocol::FailureClass;
use regex::Regex;

use crate::{AdapterError, QuotaWindow};

fn re(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("classifier pattern")
}

static USER_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(unsafe path|budget (exceeded|exhausted|limit)|sandbox (denied|violation))\b")
});
static DISK_QUOTA: LazyLock<Regex> = LazyLock::new(|| re(r"\bdisk quota\b|\bEDQUOT\b"));
static QUOTA: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        re(r"\b(insufficient_quota|usage limit|credit balance)\b"),
        re(r"\b(quota|plan limit) (exceeded|exhausted|reached)\b"),
        re(r"\b(plan|monthly|weekly|daily|usage|api) quota\b"),
    ]
});
static RATE_LIMITED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        re(r"\brate[ _-]?limit(ed|s)?\b"),
        re(r"\btoo many requests\b"),
        re(r"\boverloaded(_error)?\b"),
        re(r"\b(http|status|status code|error|code)[ :=]+429\b"),
    ]
});
static AUTH: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        re(
            r"\b(not logged in|unauthenticated|login required|authentication required|please (log|sign) ?in)\b",
        ),
        re(r"\b(http|status|status code|error|code)[ :=]+401\b"),
    ]
});

/// Compiles manifest `[team] quota_patterns`; an invalid regex is skipped.
pub fn compile_quota_patterns(patterns: &[String]) -> Vec<Regex> {
    patterns
        .iter()
        .filter_map(|p| Regex::new(&format!("(?i){p}")).ok())
        .collect()
}

/// Classifies an adapter failure. Rules run in design order and the first match wins.
pub fn classify(err: &AdapterError, extra: &[Regex]) -> FailureClass {
    if matches!(
        err,
        AdapterError::UnknownEngine(_) | AdapterError::NotYetImplemented(..)
    ) {
        return FailureClass::UserError;
    }
    let message = match err {
        AdapterError::Execution(m) => m.clone(),
        other => other.to_string(),
    };
    let any = |set: &[Regex]| set.iter().any(|r| r.is_match(&message));
    if USER_ERROR.is_match(&message) {
        FailureClass::UserError
    } else if any(extra) {
        FailureClass::Quota
    } else if DISK_QUOTA.is_match(&message) {
        FailureClass::Transient
    } else if any(&QUOTA) {
        FailureClass::Quota
    } else if any(&RATE_LIMITED) {
        FailureClass::RateLimited
    } else if any(&AUTH) {
        FailureClass::AuthRequired
    } else {
        FailureClass::Transient
    }
}

/// The latest reset time among exhausted windows (`used_percent >= 100`), if any has one.
pub fn quota_reset_at(windows: &[QuotaWindow]) -> Option<i64> {
    windows
        .iter()
        .filter(|w| w.used_percent >= 100)
        .filter_map(|w| w.resets_at)
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec(m: &str) -> AdapterError {
        AdapterError::Execution(m.into())
    }

    fn class(m: &str) -> FailureClass {
        classify(&exec(m), &[])
    }

    fn window(pct: u32, resets: Option<i64>) -> QuotaWindow {
        QuotaWindow {
            label: "w".into(),
            used_percent: pct,
            resets_at: resets,
            window_mins: None,
        }
    }

    #[test]
    fn one_positive_case_per_rule() {
        use FailureClass::*;
        for (m, want) in [
            ("unsafe path outside worktree rejected: ../x", UserError),
            ("Budget exceeded for this session", UserError),
            ("sandbox denied the write", UserError),
            ("insufficient_quota", Quota),
            ("You hit your usage limit", Quota),
            ("Your credit balance is too low", Quota),
            ("monthly quota reached", Quota),
            ("plan limit exhausted", Quota),
            ("weekly quota", Quota),
            ("HTTP 429", RateLimited),
            ("rate limit exceeded", RateLimited),
            ("Too Many Requests", RateLimited),
            ("overloaded_error", RateLimited),
            ("status code: 429", RateLimited),
            ("HTTP 401 unauthorized", AuthRequired),
            ("not logged in", AuthRequired),
            ("Please sign in to continue", AuthRequired),
            ("connection reset by peer", Transient),
        ] {
            assert_eq!(class(m), want, "{m}");
        }
    }

    #[test]
    fn quota_wins_over_rate_limit_and_user_error_wins_over_all() {
        assert_eq!(
            class("rate limit hit: usage limit reached"),
            FailureClass::Quota
        );
        assert_eq!(
            class("insufficient_quota (rate limit)"),
            FailureClass::Quota
        );
        assert_eq!(
            class("budget exceeded: insufficient_quota"),
            FailureClass::UserError
        );
    }

    #[test]
    fn manifest_patterns_come_first_and_invalid_ones_are_skipped() {
        let extra = compile_quota_patterns(&["(unclosed".into(), "out of fuel".into()]);
        assert_eq!(extra.len(), 1);
        assert_eq!(classify(&exec("Out of fuel"), &extra), FailureClass::Quota);
        // A manifest pattern beats the built-in rate-limit rule.
        assert_eq!(
            classify(&exec("out of fuel, rate limit"), &extra),
            FailureClass::Quota
        );
        assert_eq!(classify(&exec("Out of fuel"), &[]), FailureClass::Transient);
    }

    #[test]
    fn user_error_variants_and_io_errors() {
        assert_eq!(
            classify(&AdapterError::UnknownEngine("x".into()), &[]),
            FailureClass::UserError
        );
        assert_eq!(
            classify(
                &AdapterError::NotYetImplemented(
                    "rovo".into(),
                    anvil_protocol::TransportKind::HttpSse
                ),
                &[]
            ),
            FailureClass::UserError
        );
        let io = AdapterError::Io(std::io::Error::other("broken pipe"));
        assert_eq!(classify(&io, &[]), FailureClass::Transient);
    }

    #[test]
    fn bare_numbers_and_disk_quota_stay_transient() {
        for m in [
            "port 4291",
            "file401.rs",
            "listen on port 429",
            "disk quota exceeded",
            "EDQUOT",
            "write failed: Disk quota exceeded (EDQUOT)",
            "сбой сети",
            "网络错误",
            "",
        ] {
            assert_eq!(class(m), FailureClass::Transient, "{m}");
        }
    }

    #[test]
    fn reset_time_comes_from_exhausted_windows_only() {
        assert_eq!(quota_reset_at(&[]), None);
        assert_eq!(quota_reset_at(&[window(99, Some(10))]), None);
        assert_eq!(quota_reset_at(&[window(100, Some(10))]), Some(10));
        assert_eq!(quota_reset_at(&[window(150, Some(10))]), Some(10));
        assert_eq!(
            quota_reset_at(&[
                window(100, Some(10)),
                window(120, Some(50)),
                window(30, Some(99))
            ]),
            Some(50)
        );
        assert_eq!(quota_reset_at(&[window(100, None)]), None);
        assert_eq!(
            quota_reset_at(&[window(100, None), window(100, Some(7))]),
            Some(7)
        );
    }
}
