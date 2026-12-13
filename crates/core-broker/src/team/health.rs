use anvil_protocol::{EngineHealth, FailureClass, HealthStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthPolicy {
    /// Consecutive transient failures that take an engine down (setting range 2-10).
    pub fail_threshold: u32,
    pub base_cooldown_s: i64,
    pub max_cooldown_s: i64,
}

impl Default for HealthPolicy {
    fn default() -> Self {
        Self {
            fail_threshold: 3,
            base_cooldown_s: 60,
            max_cooldown_s: 3600,
        }
    }
}

/// The status as callers should see it: a stored `Down` whose cooldown has expired is `Probation`.
pub fn effective(h: &EngineHealth, now: i64) -> HealthStatus {
    match h.status {
        HealthStatus::Down if h.cooldown_until.is_none_or(|c| c <= now) => HealthStatus::Probation,
        other => other,
    }
}

/// `min(base * 2^min(down_count, 20), max)`, computed from the old `down_count`.
fn backoff(h: &EngineHealth, policy: &HealthPolicy) -> i64 {
    let factor = 1i64 << h.down_count.min(20);
    policy
        .base_cooldown_s
        .saturating_mul(factor)
        .min(policy.max_cooldown_s)
}

fn go_down(h: &mut EngineHealth, cooldown: i64, now: i64) {
    h.status = HealthStatus::Down;
    h.cooldown_until = Some(now.saturating_add(cooldown));
    h.down_count = h.down_count.saturating_add(1);
}

pub fn on_success(h: &EngineHealth, now: i64) -> EngineHealth {
    let mut next = h.clone();
    if effective(h, now) == HealthStatus::Probation {
        next.down_count = 0;
    }
    next.status = HealthStatus::Healthy;
    next.consecutive_failures = 0;
    next.cooldown_until = None;
    next
}

/// Applies one failed turn. `reset_at` is the quota reset time when the engine reported one.
pub fn on_failure(
    h: &EngineHealth,
    class: FailureClass,
    now: i64,
    reset_at: Option<i64>,
    policy: &HealthPolicy,
) -> EngineHealth {
    if class == FailureClass::UserError {
        return h.clone();
    }
    let eff = effective(h, now);
    let mut next = h.clone();
    next.consecutive_failures = next.consecutive_failures.saturating_add(1);
    next.last_error_class = Some(class);
    match class {
        FailureClass::AuthRequired => go_down(&mut next, policy.max_cooldown_s, now),
        FailureClass::Quota | FailureClass::RateLimited => match reset_at {
            Some(r) if r > now => {
                next.status = HealthStatus::Down;
                next.cooldown_until = Some(r);
                next.down_count = next.down_count.saturating_add(1);
            }
            _ => go_down(&mut next, backoff(h, policy), now),
        },
        FailureClass::Transient => {
            if eff == HealthStatus::Probation {
                go_down(&mut next, backoff(h, policy), now);
            } else if eff == HealthStatus::Down {
                // Already down inside its cooldown: count the failure, keep the cooldown.
            } else if next.consecutive_failures >= policy.fail_threshold {
                go_down(&mut next, backoff(h, policy), now);
            } else if next.consecutive_failures >= 2 {
                next.status = HealthStatus::Degraded;
            }
        }
        FailureClass::UserError => {}
    }
    next
}

/// A turn succeeded but its quota windows are exhausted until `reset_at`: take the engine down
/// until then without counting a failure. A reset in the past does nothing.
pub fn mark_down_until(h: &EngineHealth, reset_at: i64, now: i64) -> EngineHealth {
    if reset_at <= now {
        return h.clone();
    }
    let mut next = h.clone();
    next.status = HealthStatus::Down;
    next.cooldown_until = Some(reset_at);
    next.down_count = next.down_count.saturating_add(1);
    next
}

/// Admin reset: back to the default healthy state.
pub fn reset() -> EngineHealth {
    EngineHealth::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 10_000;

    fn fail_n(n: u32, class: FailureClass, policy: &HealthPolicy) -> EngineHealth {
        let mut h = EngineHealth::default();
        for _ in 0..n {
            h = on_failure(&h, class, NOW, None, policy);
        }
        h
    }

    #[test]
    fn three_transient_failures_go_down() {
        let p = HealthPolicy::default();
        assert_eq!(
            fail_n(1, FailureClass::Transient, &p).status,
            HealthStatus::Healthy
        );
        assert_eq!(
            fail_n(2, FailureClass::Transient, &p).status,
            HealthStatus::Degraded
        );
        let down = fail_n(3, FailureClass::Transient, &p);
        assert_eq!(down.status, HealthStatus::Down);
        assert_eq!(down.consecutive_failures, 3);
        assert_eq!(down.cooldown_until, Some(NOW + 60));
        assert_eq!(down.down_count, 1);
        assert_eq!(down.last_error_class, Some(FailureClass::Transient));
    }

    #[test]
    fn threshold_is_honored() {
        let two = HealthPolicy {
            fail_threshold: 2,
            ..Default::default()
        };
        assert_eq!(
            fail_n(1, FailureClass::Transient, &two).status,
            HealthStatus::Healthy
        );
        assert_eq!(
            fail_n(2, FailureClass::Transient, &two).status,
            HealthStatus::Down
        );
        let ten = HealthPolicy {
            fail_threshold: 10,
            ..Default::default()
        };
        assert_eq!(
            fail_n(9, FailureClass::Transient, &ten).status,
            HealthStatus::Degraded
        );
        assert_eq!(
            fail_n(10, FailureClass::Transient, &ten).status,
            HealthStatus::Down
        );
    }

    #[test]
    fn quota_goes_down_at_once_until_the_reset_or_by_backoff() {
        let p = HealthPolicy::default();
        let fresh = EngineHealth::default();
        let with_reset = on_failure(&fresh, FailureClass::Quota, NOW, Some(NOW + 500), &p);
        assert_eq!(with_reset.status, HealthStatus::Down);
        assert_eq!(with_reset.cooldown_until, Some(NOW + 500));
        let past = on_failure(&fresh, FailureClass::Quota, NOW, Some(NOW - 1), &p);
        assert_eq!(past.cooldown_until, Some(NOW + 60));
        let seasoned = EngineHealth {
            down_count: 3,
            ..Default::default()
        };
        let next = on_failure(&seasoned, FailureClass::RateLimited, NOW, None, &p);
        assert_eq!(next.cooldown_until, Some(NOW + 480));
        assert_eq!(next.down_count, 4);
        let capped = EngineHealth {
            down_count: 30,
            ..Default::default()
        };
        let next = on_failure(&capped, FailureClass::Quota, NOW, None, &p);
        assert_eq!(next.cooldown_until, Some(NOW + 3600));
    }

    #[test]
    fn auth_required_uses_the_cap_and_user_error_changes_nothing() {
        let p = HealthPolicy::default();
        let h = on_failure(
            &EngineHealth::default(),
            FailureClass::AuthRequired,
            NOW,
            None,
            &p,
        );
        assert_eq!(h.status, HealthStatus::Down);
        assert_eq!(h.cooldown_until, Some(NOW + 3600));
        let before = EngineHealth {
            consecutive_failures: 1,
            ..Default::default()
        };
        assert_eq!(
            on_failure(&before, FailureClass::UserError, NOW, None, &p),
            before
        );
    }

    #[test]
    fn expired_down_is_probation_and_recovers_or_doubles() {
        let p = HealthPolicy::default();
        let down = EngineHealth {
            status: HealthStatus::Down,
            cooldown_until: Some(NOW - 1),
            down_count: 1,
            consecutive_failures: 3,
            last_error_class: Some(FailureClass::Transient),
        };
        assert_eq!(effective(&down, NOW), HealthStatus::Probation);
        assert_eq!(effective(&down, NOW - 5), HealthStatus::Down);
        let ok = on_success(&down, NOW);
        assert_eq!(ok.status, HealthStatus::Healthy);
        assert_eq!(
            (ok.down_count, ok.consecutive_failures, ok.cooldown_until),
            (0, 0, None)
        );
        let bad = on_failure(&down, FailureClass::Transient, NOW, None, &p);
        assert_eq!(bad.status, HealthStatus::Down);
        assert_eq!(bad.cooldown_until, Some(NOW + 120));
        assert_eq!(bad.down_count, 2);
    }

    #[test]
    fn success_while_not_on_probation_keeps_down_count() {
        let degraded = EngineHealth {
            status: HealthStatus::Degraded,
            consecutive_failures: 2,
            down_count: 2,
            ..Default::default()
        };
        let ok = on_success(&degraded, NOW);
        assert_eq!(ok.status, HealthStatus::Healthy);
        assert_eq!((ok.consecutive_failures, ok.down_count), (0, 2));
    }

    #[test]
    fn a_failure_inside_the_cooldown_keeps_the_cooldown() {
        let p = HealthPolicy::default();
        let down = fail_n(3, FailureClass::Transient, &p);
        let again = on_failure(&down, FailureClass::Transient, NOW + 1, None, &p);
        assert_eq!(again.cooldown_until, down.cooldown_until);
        assert_eq!(again.down_count, down.down_count);
        assert_eq!(again.consecutive_failures, 4);
    }

    #[test]
    fn mark_down_until_and_reset() {
        let h = EngineHealth {
            consecutive_failures: 1,
            ..Default::default()
        };
        assert_eq!(mark_down_until(&h, NOW, NOW), h);
        assert_eq!(mark_down_until(&h, NOW - 5, NOW), h);
        let down = mark_down_until(&h, NOW + 900, NOW);
        assert_eq!(down.status, HealthStatus::Down);
        assert_eq!(down.cooldown_until, Some(NOW + 900));
        assert_eq!(down.consecutive_failures, 1);
        assert_eq!(down.down_count, 1);
        assert_eq!(reset(), EngineHealth::default());
    }
}
