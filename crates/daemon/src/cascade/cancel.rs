//! A cloneable cancel flag (the workspace has no `tokio-util`, and one `watch` channel suffices).
use std::sync::Arc;

use tokio::sync::watch;

#[derive(Clone)]
pub struct Cancel(Arc<watch::Sender<bool>>);

impl Default for Cancel {
    fn default() -> Self {
        Self(Arc::new(watch::channel(false).0))
    }
}

// The controller (next feature) cancels runs; until then only tests call these two.
#[cfg_attr(not(test), allow(dead_code))]
impl Cancel {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    /// Resolves once `cancel()` was called (immediately if it already was).
    pub async fn cancelled(&self) {
        let mut rx = self.0.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_resolves_after_and_before_cancel() {
        let c = Cancel::default();
        assert!(!c.is_cancelled());
        let c2 = c.clone();
        let h = tokio::spawn(async move { c2.cancelled().await });
        tokio::task::yield_now().await;
        c.cancel();
        h.await.unwrap();
        c.cancelled().await;
        assert!(c.is_cancelled());
    }
}
