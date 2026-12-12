use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anvil_protocol::{AgUiFrame, Approval, AutonomyTier};
use anvil_store::{Store, StoreError};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot};

use crate::autonomy::{PolicyDecision, ToolCategory, evaluate};
use crate::hooks::{HookBus, HookError, HookOutcome, Trigger};
use crate::ratelimit::TurnRateLimiter;

#[derive(Debug, Error)]
pub enum BrokerError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Hook(#[from] HookError),
    #[error("approval {0} is already resolved")]
    AlreadyResolved(String),
}

#[derive(Debug, Clone)]
pub struct ToolRequest {
    pub session_id: String,
    pub tier: AutonomyTier,
    pub tool_name: String,
    pub category: ToolCategory,
    /// Path or command line the tool acts on.
    pub subject: String,
    /// Directory hooks run in (the session worktree).
    pub cwd: PathBuf,
    pub hook_depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// `context` is hook stdout to append to the tail turn message.
    Allowed {
        context: Vec<String>,
    },
    Denied {
        reason: String,
    },
}

/// Every tool call goes through [`Broker::authorize`]: autonomy policy, then
/// `PreToolUse` hooks, then (if required) a suspended human approval.
pub struct Broker {
    store: Store,
    events_tx: broadcast::Sender<AgUiFrame>,
    hooks: HookBus,
    limiter: TurnRateLimiter,
    waiters: Mutex<HashMap<String, oneshot::Sender<bool>>>,
}

impl Broker {
    pub fn new(
        store: Store,
        events_tx: broadcast::Sender<AgUiFrame>,
        hooks: HookBus,
        limiter: TurnRateLimiter,
    ) -> Self {
        Self {
            store,
            events_tx,
            hooks,
            limiter,
            waiters: Mutex::default(),
        }
    }

    /// Counts one turn against the session's rate limit.
    pub fn check_turn(&self, session_id: &str) -> Result<(), Duration> {
        self.limiter.check(session_id)
    }

    pub async fn authorize(&self, req: &ToolRequest) -> Result<Verdict, BrokerError> {
        let decision = evaluate(req.tier, req.category);
        if decision == PolicyDecision::Deny {
            return Ok(Verdict::Denied {
                reason: format!(
                    "autonomy tier '{}' denies {}",
                    req.tier.as_str(),
                    req.category.as_str()
                ),
            });
        }
        let subject = if req.tool_name.is_empty() {
            &req.subject
        } else {
            &req.tool_name
        };
        let context = match self
            .hooks
            .run(Trigger::PreToolUse, subject, &req.cwd, req.hook_depth)
            .await?
        {
            HookOutcome::Block { hook, reason } => {
                return Ok(Verdict::Denied {
                    reason: format!("blocked by hook '{hook}': {reason}"),
                });
            }
            HookOutcome::Continue { context } => context,
        };
        if decision == PolicyDecision::Allow {
            return Ok(Verdict::Allowed { context });
        }
        let approval = self.store.create_approval(
            &req.session_id,
            &req.tool_name,
            req.category.as_str(),
            &req.subject,
        )?;
        let (tx, rx) = oneshot::channel();
        self.waiters
            .lock()
            .expect("waiters lock")
            .insert(approval.id.clone(), tx);
        let _ = self.events_tx.send(AgUiFrame::ApprovalRequested {
            approval: approval.clone(),
        });
        // ponytail: if the caller drops this future (turn cancelled) the approval stays
        // `pending` in the inbox; add expiry/cancel handling when the UI needs it.
        match rx.await {
            Ok(true) => Ok(Verdict::Allowed { context }),
            Ok(false) => Ok(Verdict::Denied {
                reason: "denied by user".into(),
            }),
            Err(_) => Ok(Verdict::Denied {
                reason: "approval abandoned".into(),
            }),
        }
    }

    /// Resolves a pending approval and wakes the suspended tool call, if any.
    pub fn resolve(
        &self,
        id: &str,
        approve: bool,
        note: Option<&str>,
    ) -> Result<Approval, BrokerError> {
        let approval = self
            .store
            .resolve_approval(id, approve, note)?
            .ok_or_else(|| BrokerError::AlreadyResolved(id.to_string()))?;
        if let Some(tx) = self.waiters.lock().expect("waiters lock").remove(id) {
            let _ = tx.send(approve);
        }
        let _ = self.events_tx.send(AgUiFrame::ApprovalResolved {
            approval: approval.clone(),
        });
        Ok(approval)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::Hook;
    use anvil_protocol::ApprovalStatus;
    use std::sync::Arc;

    fn setup(hooks: Vec<Hook>) -> (Arc<Broker>, Store, String) {
        let store = Store::open_in_memory().unwrap();
        let p = store.create_project("p", "/tmp/p", "main").unwrap();
        let s = store
            .create_session(
                &p.id,
                None,
                "mock",
                "wt",
                "/tmp/wt",
                AutonomyTier::Low,
                None,
            )
            .unwrap();
        let (tx, _) = broadcast::channel(16);
        let broker = Broker::new(
            store.clone(),
            tx,
            HookBus::new(hooks).unwrap(),
            TurnRateLimiter::per_minute(100),
        );
        (Arc::new(broker), store, s.id)
    }

    fn req(sid: &str, tier: AutonomyTier, cat: ToolCategory) -> ToolRequest {
        ToolRequest {
            session_id: sid.into(),
            tier,
            tool_name: "run_command".into(),
            category: cat,
            subject: "cargo build".into(),
            cwd: PathBuf::from("."),
            hook_depth: 0,
        }
    }

    #[tokio::test]
    async fn low_autonomy_pauses_shell_until_approved() {
        let (broker, store, sid) = setup(vec![]);
        let r = req(&sid, AutonomyTier::Low, ToolCategory::ShellBuild);
        let b = broker.clone();
        let task = tokio::spawn(async move { b.authorize(&r).await.unwrap() });
        let id = loop {
            if let Some(a) = store
                .list_approvals(Some(ApprovalStatus::Pending))
                .unwrap()
                .first()
            {
                break a.id.clone();
            }
            tokio::task::yield_now().await;
        };
        assert!(!task.is_finished());
        broker.resolve(&id, true, None).unwrap();
        assert_eq!(task.await.unwrap(), Verdict::Allowed { context: vec![] });
        assert!(matches!(
            broker.resolve(&id, false, None),
            Err(BrokerError::AlreadyResolved(_))
        ));
    }

    #[tokio::test]
    async fn denied_by_user_and_by_tier() {
        let (broker, store, sid) = setup(vec![]);
        let denied = req(&sid, AutonomyTier::ReadOnly, ToolCategory::FsWrite);
        assert!(matches!(
            broker.authorize(&denied).await.unwrap(),
            Verdict::Denied { .. }
        ));
        let r = req(&sid, AutonomyTier::Low, ToolCategory::FsWrite);
        let b = broker.clone();
        let task = tokio::spawn(async move { b.authorize(&r).await.unwrap() });
        let id = loop {
            if let Some(a) = store.list_approvals(None).unwrap().first() {
                break a.id.clone();
            }
            tokio::task::yield_now().await;
        };
        broker.resolve(&id, false, Some("no")).unwrap();
        assert!(matches!(task.await.unwrap(), Verdict::Denied { .. }));
        assert_eq!(
            store.get_approval(&id).unwrap().status,
            ApprovalStatus::Denied
        );
    }

    #[tokio::test]
    async fn hook_exit_2_blocks_before_any_approval_is_raised() {
        #[cfg(windows)]
        let cmd = "echo no 1>&2 & exit 2";
        #[cfg(not(windows))]
        let cmd = "echo no 1>&2; exit 2";
        let hook = Hook {
            name: "guard".into(),
            trigger: Trigger::PreToolUse,
            matcher: None,
            command: cmd.into(),
            timeout_ms: Some(2000),
        };
        let (broker, store, sid) = setup(vec![hook]);
        let v = broker
            .authorize(&req(&sid, AutonomyTier::Low, ToolCategory::ShellBuild))
            .await
            .unwrap();
        assert!(matches!(v, Verdict::Denied { ref reason } if reason.contains("guard")));
        assert!(store.list_approvals(None).unwrap().is_empty());
    }
}
