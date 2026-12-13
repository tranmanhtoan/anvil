//! Security choke point: graded autonomy, hook bus, approval inbox, rate limiting, secrets.
pub mod autonomy;
pub mod broker;
pub mod hooks;
pub mod ratelimit;
pub mod secrets;
pub mod team;

pub use autonomy::{PolicyDecision, ToolCategory, evaluate};
pub use broker::{Broker, BrokerError, ToolRequest, Verdict};
pub use hooks::{Hook, HookBus, HookError, HookOutcome, Trigger};
pub use ratelimit::TurnRateLimiter;
pub use secrets::{MemorySecretStore, SecretStore};
