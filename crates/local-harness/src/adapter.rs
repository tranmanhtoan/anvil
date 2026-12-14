//! `local` engine: the built-in harness exposed as an [`EngineAdapter`].

use std::sync::Arc;
use std::time::Duration;

use anvil_adapters::{
    AdapterError, AdapterResult, EngineAdapter, TokenUsage, TurnInput, TurnOutput,
};
use anvil_broker::Broker;
use anvil_sandbox::SandboxPolicy;
use async_trait::async_trait;

use crate::agent::{AgentLimits, run_agent};
use crate::prompt::{MapCache, StablePrefix, git_status, tail_message};
use crate::tools::{self, ToolEnv};
use crate::wire::{Endpoint, WireClient, WireKind};

#[derive(Debug, Clone)]
pub struct LocalConfig {
    pub base_url: String,
    /// `None`: use the first model the server lists.
    pub model: Option<String>,
    pub wire: WireKind,
    pub api_key: Option<String>,
    pub num_ctx: Option<u32>,
    pub limits: AgentLimits,
    pub idle_timeout: Duration,
    /// The session's enabled pack skills (a snapshot taken when the session or wave started).
    pub pack_skills: Vec<anvil_protocol::SkillSummary>,
}

impl Default for LocalConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434".into(),
            model: None,
            wire: WireKind::Ollama,
            api_key: None,
            num_ctx: None,
            limits: AgentLimits::default(),
            idle_timeout: Duration::from_secs(300),
            pack_skills: Vec::new(),
        }
    }
}

impl LocalConfig {
    /// `ANVIL_LOCAL_BASE_URL`, `ANVIL_LOCAL_MODEL`, `ANVIL_LOCAL_WIRE` (`ollama` | `openai` | `anthropic`; inferred from the URL when unset),
    /// `ANVIL_LOCAL_API_KEY`, `ANVIL_LOCAL_NUM_CTX`. Defaults target Ollama on its usual port.
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let mut c = Self::default();
        if let Some(v) = var("ANVIL_LOCAL_BASE_URL") {
            c.base_url = v;
        }
        c.model = var("ANVIL_LOCAL_MODEL");
        c.api_key = var("ANVIL_LOCAL_API_KEY");
        c.num_ctx = var("ANVIL_LOCAL_NUM_CTX").and_then(|v| v.parse().ok());
        c.wire = wire_for(var("ANVIL_LOCAL_WIRE").as_deref(), &c.base_url);
        c
    }
}

/// An explicit `openai` / `anthropic` / `ollama` wins; otherwise Ollama's port means its
/// native API, anything else is assumed to speak the OpenAI wire (LM Studio, vLLM, ...).
pub fn wire_for(explicit: Option<&str>, base_url: &str) -> WireKind {
    match explicit.map(str::to_ascii_lowercase).as_deref() {
        Some("anthropic") => WireKind::Anthropic,
        Some("openai") => WireKind::OpenAi,
        Some("ollama") => WireKind::Ollama,
        _ if base_url.contains(":11434") => WireKind::Ollama,
        _ => WireKind::OpenAi,
    }
}

pub struct LocalAdapter {
    broker: Arc<Broker>,
    cfg: LocalConfig,
    maps: MapCache,
}

impl LocalAdapter {
    pub fn new(broker: Arc<Broker>, cfg: LocalConfig) -> Self {
        Self {
            broker,
            cfg,
            maps: MapCache::default(),
        }
    }
}

#[async_trait]
impl EngineAdapter for LocalAdapter {
    fn id(&self) -> &str {
        "local"
    }

    async fn run_turn(&self, input: TurnInput) -> AdapterResult<TurnOutput> {
        let mut endpoint = Endpoint {
            base_url: self.cfg.base_url.clone(),
            model: self.cfg.model.clone().unwrap_or_default(),
            wire: self.cfg.wire,
            api_key: self.cfg.api_key.clone(),
            num_ctx: self.cfg.num_ctx,
            max_tokens: 8192,
            idle_timeout: self.cfg.idle_timeout,
        };
        if endpoint.model.is_empty() {
            endpoint.model = WireClient::new(endpoint.clone())?.first_model().await?;
        }
        let client = WireClient::new(endpoint)?;

        let map = self.maps.get(&input.worktree_path).await;
        let prefix = StablePrefix::new(&map, tools::specs(), &self.cfg.pack_skills);
        let user_message = tail_message(&input.prompt, &git_status(&input.worktree_path).await);
        let env = ToolEnv {
            broker: self.broker.clone(),
            policy: SandboxPolicy::new(&input.worktree_path),
            session_id: input.session_id.clone(),
            tier: input.autonomy_tier,
        };
        let mut limits = self.cfg.limits.clone();
        if let Some(n) = self.cfg.num_ctx {
            limits.context_tokens = n as usize;
        }
        let run = run_agent(&client, &env, &prefix, user_message, &limits).await?;
        Ok(TurnOutput {
            events: run.events,
            cost_usd: 0.0,
            usage: TokenUsage {
                input_tokens: run.usage.input_tokens,
                output_tokens: run.usage.output_tokens,
                cached_tokens: run.usage.cached_tokens,
                context_tokens: run.last_context,
                context_window: limits.context_tokens as u64,
            },
            quota: Vec::new(),
        })
    }
}

impl From<crate::HarnessError> for AdapterError {
    fn from(e: crate::HarnessError) -> Self {
        AdapterError::Execution(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_is_inferred_unless_set() {
        assert_eq!(wire_for(None, "http://127.0.0.1:11434"), WireKind::Ollama);
        assert_eq!(
            wire_for(None, "http://127.0.0.1:11434/v1"),
            WireKind::Ollama
        );
        assert_eq!(wire_for(None, "http://127.0.0.1:1234/v1"), WireKind::OpenAi);
        assert_eq!(
            wire_for(Some("OpenAI"), "http://127.0.0.1:11434/v1"),
            WireKind::OpenAi
        );
        assert_eq!(
            wire_for(Some("anthropic"), "http://h:1"),
            WireKind::Anthropic
        );
    }
}
