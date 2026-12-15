//! Tools implemented by the daemon itself (not by an upstream server). The gateway lists them
//! as `anvil__<name>` and still asks the [`crate::Authorizer`] (server `anvil`) before a call.
use async_trait::async_trait;
use serde_json::Value;

use crate::CallContext;

/// Server name and tool prefix of builtin tools. No upstream may use it.
pub const RESERVED_SERVER: &str = "anvil";

#[async_trait]
pub trait Builtin: Send + Sync {
    /// Tool descriptors with their plain names (the gateway adds the `anvil__` prefix).
    fn tools(&self, ctx: &CallContext) -> Vec<Value>;
    /// Runs one tool; the result is an MCP `tools/call` result (`isError` on failure).
    async fn call(&self, ctx: &CallContext, tool: &str, args: Value) -> Value;
}

/// No builtin tools: `Gateway::handle` behaves exactly as before.
pub struct NoBuiltin;

#[async_trait]
impl Builtin for NoBuiltin {
    fn tools(&self, _: &CallContext) -> Vec<Value> {
        Vec::new()
    }
    async fn call(&self, _: &CallContext, tool: &str, _: Value) -> Value {
        serde_json::json!({ "isError": true, "content": [{ "type": "text", "text": format!("unknown tool '{tool}'") }] })
    }
}
