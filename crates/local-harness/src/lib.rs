//! Built-in local-model coding harness (`local` engine): Hashline edits, a KV-cache-stable
//! prompt, streaming OpenAI and Anthropic wire clients, tool-call repair, and a nudging loop.
//! Every tool call goes through the broker and the sandbox.

pub mod adapter;
pub mod agent;
pub mod compact;
pub mod device;
pub mod hashline;
pub mod prompt;
pub mod repair;
pub mod tools;
pub mod wire;

pub use adapter::{LocalAdapter, LocalConfig};
pub use agent::{AgentLimits, AgentRun, Ending, run_agent};

#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("{0}")]
    Http(String),
    #[error("the model server answered {0}: {1}")]
    Status(u16, String),
    #[error("unreadable response from the model server: {0}")]
    Decode(String),
    #[error("model error: {0}")]
    Model(String),
    #[error("{0}")]
    Config(String),
}
