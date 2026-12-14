//! Device tiering in the daemon: which local model a turn runs on, and `/v1/device`.
use std::sync::Arc;
use std::time::Duration;

use anvil_adapters::EngineAdapter;
use anvil_local_harness::LocalConfig;
use anvil_local_harness::device::{DeviceProbe, Selection, SystemProbe, tier_of, validate_chain};
use anvil_protocol::device::{ChainEntry, DeviceSnapshot, DeviceView};
use anvil_protocol::{AgUiFrame, EventKind, Session, SessionEvent, TransportKind};
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use serde_json::json;

use crate::turn::unix_now;
use crate::{ApiError, AppState};

const CHAIN_KEY: &str = "device.fallback_chain";
const HOLD_KEY: &str = "device.upgrade_hold_s";
const DEFAULT_HOLD_S: u32 = 120;
const OBSERVE_EVERY: Duration = Duration::from_secs(15);

/// Reads a snapshot from a JSON file on every call (debug builds only, via `ANVIL_DEVICE_FAKE`).
#[cfg(debug_assertions)]
struct FileProbe(std::path::PathBuf);

#[cfg(debug_assertions)]
impl DeviceProbe for FileProbe {
    fn snapshot(&self) -> DeviceSnapshot {
        std::fs::read_to_string(&self.0)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
}

/// The real probe, or in debug builds a snapshot file named by `ANVIL_DEVICE_FAKE`.
pub(crate) fn probe_from_env() -> Arc<dyn DeviceProbe> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("ANVIL_DEVICE_FAKE").filter(|p| !p.is_empty()) {
        return Arc::new(FileProbe(path.into()));
    }
    Arc::new(SystemProbe)
}

/// The configured chain; `None` when absent or unreadable (Phase 1 behaviour).
pub(crate) fn load_chain(state: &AppState) -> Option<Vec<ChainEntry>> {
    let raw = state.store.get_setting(CHAIN_KEY).ok().flatten()?;
    match serde_json::from_str::<Vec<ChainEntry>>(&raw) {
        Ok(chain) if validate_chain(&chain).is_ok() => Some(chain),
        _ => {
            tracing::warn!("ignoring unreadable device fallback chain");
            None
        }
    }
}

fn hold_s(state: &AppState) -> u32 {
    state
        .store
        .get_setting(HOLD_KEY)
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u32>().ok())
        .map_or(DEFAULT_HOLD_S, |v| v.min(3600))
}

async fn snapshot(state: &AppState) -> DeviceSnapshot {
    let service = state.device.clone();
    tokio::task::spawn_blocking(move || service.snapshot())
        .await
        .unwrap_or_default()
}

/// True before the session has completed any turn: a wave boundary. The `TurnComplete` written
/// at worktree creation (it carries a `phase`) is not a turn.
pub(crate) fn is_first_turn(state: &AppState, session_id: &str) -> Result<bool, ApiError> {
    Ok(!state
        .store
        .list_events(session_id, 0)?
        .iter()
        .any(|e| e.kind == EventKind::TurnComplete && e.payload.get("phase").is_none()))
}

impl AppState {
    pub(crate) fn local_config(&self, model: Option<String>) -> LocalConfig {
        #[cfg(test)]
        let mut cfg = self
            .local_override
            .lock()
            .expect("local override")
            .clone()
            .unwrap_or_else(LocalConfig::from_env);
        #[cfg(not(test))]
        let mut cfg = LocalConfig::from_env();
        if model.is_some() {
            cfg.model = model;
        }
        cfg
    }

    /// The adapter for a turn. For the `local` engine with a fallback chain, the chain picks the
    /// model; with none configured the model is exactly what `ANVIL_LOCAL_MODEL` says.
    pub(crate) async fn resolve_adapter_for(
        &self,
        session: &Session,
        new_wave: bool,
    ) -> Result<(Box<dyn EngineAdapter>, Option<Selection>), ApiError> {
        let is_local = self
            .adapters
            .get(&session.engine_id)
            .is_some_and(|m| m.transport == TransportKind::BuiltinLocal);
        let chain = if is_local { load_chain(self) } else { None };
        let skills = if is_local {
            crate::packs_skills::session_skills(self, &session.id)
        } else {
            Vec::new()
        };
        let Some(chain) = chain else {
            let adapter = self.build_adapter_with(&session.engine_id, None, skills)?;
            return Ok((adapter, None));
        };
        let snap = snapshot(self).await;
        let picked = self
            .device
            .select(&snap, &chain, hold_s(self), unix_now(), new_wave);
        let adapter =
            self.build_adapter_with(&session.engine_id, Some(picked.model.clone()), skills)?;
        Ok((adapter, Some(picked)))
    }
}

/// Writes one `model_switch` event when this session's model differs from its previous turn.
pub(crate) fn note_model_switch(
    state: &AppState,
    session: &Session,
    picked: Option<&Selection>,
) -> Result<Option<SessionEvent>, ApiError> {
    let Some(picked) = picked else {
        return Ok(None);
    };
    let Some(from) = state.device.note_model(&session.id, &picked.model) else {
        return Ok(None);
    };
    tracing::info!(session = %session.id, %from, to = %picked.model, reason = %picked.reason, "model switch");
    let ev = state.store.append_event(
        &session.id,
        EventKind::ModelSwitch,
        json!({ "from": from, "to": picked.model, "reason": picked.reason }),
        None,
    )?;
    state.emit(AgUiFrame::SessionEvent { event: ev.clone() });
    Ok(Some(ev))
}

/// Keeps the upgrade hold timer honest between turns.
pub(crate) async fn observe_loop(state: AppState) {
    loop {
        if let Some(chain) = load_chain(&state) {
            let snap = snapshot(&state).await;
            state.device.observe(&snap, &chain, unix_now());
        }
        tokio::time::sleep(OBSERVE_EVERY).await;
    }
}

fn has_data(s: &DeviceSnapshot) -> bool {
    s.ram_total_mb.is_some() || s.gpu.is_some() || s.battery.is_some() || s.thermal.is_some()
}

pub(crate) async fn get_device(State(state): State<AppState>) -> Json<DeviceView> {
    let snap = snapshot(&state).await;
    let tier = tier_of(&snap);
    Json(DeviceView {
        tier,
        recommended: state.catalog.recommend(tier),
        chain: load_chain(&state),
        probe_ok: has_data(&snap),
        snapshot: snap,
    })
}

pub(crate) async fn put_chain(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<Vec<ChainEntry>>, ApiError> {
    let chain: Vec<ChainEntry> = serde_json::from_slice(&body)
        .map_err(|e| ApiError::BadRequest(format!("invalid chain: {e}")))?;
    validate_chain(&chain).map_err(ApiError::BadRequest)?;
    state.store.set_setting(
        CHAIN_KEY,
        &serde_json::to_string(&chain).expect("chain json"),
    )?;
    state.device.reset();
    Ok(Json(chain))
}

#[cfg(test)]
mod tests;
