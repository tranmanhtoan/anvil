//! MCP gateway pieces: a Streamable-HTTP client for upstream servers (with OAuth 2.1), and the
//! JSON-RPC front that engines connect to. Every `tools/call` goes through an [`Authorizer`]
//! first, so the daemon can put each call behind an approval.
mod builtin;
mod client;
mod gateway;
mod oauth;

pub use builtin::{Builtin, NoBuiltin, RESERVED_SERVER};
pub use client::{TokenSource, Upstream};
pub use gateway::{Authorizer, CallContext, Gateway, ToolDescriptor};
pub use oauth::{OAuthFlow, OAuthStore, begin_login};

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("{0}")]
    Http(String),
    /// The server wants a (new) login.
    #[error("not signed in: {0}")]
    NeedsLogin(String),
    #[error("{0}")]
    Protocol(String),
    #[error("server error {code}: {message}")]
    Rpc { code: i64, message: String },
}

impl From<reqwest::Error> for McpError {
    fn from(e: reqwest::Error) -> Self {
        Self::Http(e.without_url().to_string())
    }
}
