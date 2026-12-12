use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Sliding-window limiter: at most `max_turns` per `window` for each session.
pub struct TurnRateLimiter {
    max_turns: usize,
    window: Duration,
    hits: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl TurnRateLimiter {
    pub fn new(max_turns: usize, window: Duration) -> Self {
        Self {
            max_turns,
            window,
            hits: Mutex::default(),
        }
    }

    pub fn per_minute(max_turns: usize) -> Self {
        Self::new(max_turns, Duration::from_secs(60))
    }

    /// Records a turn. `Err(retry_after)` when the session is over its limit.
    pub fn check(&self, session_id: &str) -> Result<(), Duration> {
        self.check_at(session_id, Instant::now())
    }

    pub fn check_at(&self, session_id: &str, now: Instant) -> Result<(), Duration> {
        let mut hits = self.hits.lock().expect("limiter lock");
        let q = hits.entry(session_id.to_string()).or_default();
        while q
            .front()
            .is_some_and(|t| now.duration_since(*t) >= self.window)
        {
            q.pop_front();
        }
        if q.len() >= self.max_turns {
            let oldest = *q.front().expect("non-empty when at limit");
            return Err(self.window.saturating_sub(now.duration_since(oldest)));
        }
        q.push_back(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_then_recovers() {
        let l = TurnRateLimiter::new(2, Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(l.check_at("s", t0).is_ok());
        assert!(l.check_at("s", t0).is_ok());
        assert!(l.check_at("s", t0).is_err());
        assert!(l.check_at("other", t0).is_ok());
        assert!(l.check_at("s", t0 + Duration::from_secs(61)).is_ok());
    }
}
