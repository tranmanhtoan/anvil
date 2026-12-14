//! Which engines have their binary installed, cached so a failover never waits on a process spawn.
//!
//! The cache is warmed at startup and refreshed in the background every 60 s. Readers never block
//! on a probe, and an engine absent from the cache counts as not installed.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::AppState;

const REFRESH_EVERY: Duration = Duration::from_secs(60);
const PRUNE_EVERY: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Default)]
pub struct InstalledCache(Arc<RwLock<HashMap<String, bool>>>);

impl InstalledCache {
    /// `false` for an engine the cache has not seen (cold cache or unknown engine).
    pub fn is_installed(&self, engine_id: &str) -> bool {
        self.0
            .read()
            .map(|m| m.get(engine_id).copied().unwrap_or(false))
            .unwrap_or(false)
    }

    pub fn replace(&self, entries: HashMap<String, bool>) {
        if let Ok(mut m) = self.0.write() {
            *m = entries;
        }
    }
}

/// Probes every manifest's healthcheck once and replaces the cache.
pub async fn refresh_installed(state: &AppState) {
    let health = anvil_adapters::check_health(state.adapters.list()).await;
    state
        .installed_cache
        .replace(health.into_iter().map(|h| (h.id, h.installed)).collect());
}

impl AppState {
    /// Starts the background jobs: the installed-engine refresh (immediately, then every 60 s)
    /// and the retention prune (at startup, then every 24 h). Call once from the daemon binary.
    pub fn spawn_background(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            loop {
                refresh_installed(&state).await;
                tokio::time::sleep(REFRESH_EVERY).await;
            }
        });
        let state = self.clone();
        tokio::spawn(crate::device::observe_loop(state));
        let state = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = state.store.prune_retention(crate::turn::unix_now()) {
                    tracing::warn!(error = %e, "retention prune failed");
                }
                tokio::time::sleep(PRUNE_EVERY).await;
            }
        });
    }
}
