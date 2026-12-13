//! Pure team policy: the engine health state machine and deputy choice. No clock, no I/O.

mod health;
mod pick;

pub use health::{HealthPolicy, effective, mark_down_until, on_failure, on_success, reset};
pub use pick::{Candidate, FailoverSettings, Tried, pick_failover};
