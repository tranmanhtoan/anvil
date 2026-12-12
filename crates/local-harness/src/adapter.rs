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
}

impl Default for LocalConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: None,
            wire: WireKind::OpenAi,
            api_key: None,
            num_ctx: None,
            limits: AgentLimits::default(),
            idle_timeout: Duration::from_secs(300),
        }
    }
}

impl LocalConfig {
    /// `ANVIL_LOCAL_BASE_URL`, `ANVIL_LOCAL_MODEL`, `ANVIL_LOCAL_WIRE` (`openai` | `anthropic`),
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
        if var("ANVIL_LOCAL_WIRE").is_some_and(|w| w.eq_ignore_ascii_case("anthropic")) {
            c.wire = WireKind::Anthropic;
        }
        c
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
        let prefix = StablePrefix::new(&map, tools::specs());
        let user_message = tail_message(&input.prompt, &git_status(&input.worktree_path).await);
        let env = ToolEnv {
            broker: self.broker.clone(),
            policy: SandboxPolicy::new(&input.worktree_path),
            session_id: input.session_id.clone(),
            tier: input.autonomy_tier,
        };
        let run = run_agent(&client, &env, &prefix, user_message, &self.cfg.limits).await?;
        Ok(TurnOutput {
            events: run.events,
            cost_usd: 0.0,
            usage: TokenUsage {
                input_tokens: run.usage.input_tokens,
                output_tokens: run.usage.output_tokens,
                cached_tokens: run.usage.cached_tokens,
            },
        })
    }
}

impl From<crate::HarnessError> for AdapterError {
    fn from(e: crate::HarnessError) -> Self {
        AdapterError::Execution(e.to_string())
    }
}
