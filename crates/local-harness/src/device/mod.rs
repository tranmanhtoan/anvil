//! Device tiering: probe the machine, rank the models it can run, and pick one from a fallback
//! chain. The state that decides upgrades belongs to the device, not to a session.
pub mod chain;
pub mod probe;
pub mod tier;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anvil_protocol::device::{ChainEntry, DeviceSnapshot};

pub use chain::{SelState, Selection, observe, select, validate_chain};
pub use probe::{DeviceProbe, FakeProbe, SystemProbe};
pub use tier::{Catalog, effective_model_mb, tier_of};

/// Probe, device-wide selection state, and the last model each session ran on.
pub struct DeviceService {
    probe: Arc<dyn DeviceProbe>,
    state: Mutex<SelState>,
    last_model: Mutex<HashMap<String, String>>,
}

impl DeviceService {
    pub fn new(probe: Arc<dyn DeviceProbe>) -> Self {
        Self {
            probe,
            state: Mutex::default(),
            last_model: Mutex::default(),
        }
    }

    /// Blocking: runs external commands. Call from `spawn_blocking`.
    pub fn snapshot(&self) -> DeviceSnapshot {
        self.probe.snapshot()
    }

    pub fn observe(&self, snapshot: &DeviceSnapshot, chain: &[ChainEntry], now: i64) {
        let mut st = self.state.lock().expect("device state");
        observe(&mut st, snapshot, chain, now);
    }

    pub fn select(
        &self,
        snapshot: &DeviceSnapshot,
        chain: &[ChainEntry],
        hold_s: u32,
        now: i64,
        new_wave: bool,
    ) -> Selection {
        let mut st = self.state.lock().expect("device state");
        select(&mut st, snapshot, chain, hold_s, now, new_wave)
    }

    /// Forgets the selection (the chain was replaced).
    pub fn reset(&self) {
        *self.state.lock().expect("device state") = SelState::default();
    }

    /// Records the model a session ran on; returns the previous one when it differs.
    pub fn note_model(&self, session_id: &str, model: &str) -> Option<String> {
        let mut map = self.last_model.lock().expect("device sessions");
        let prev = map.insert(session_id.to_string(), model.to_string());
        prev.filter(|p| p != model)
    }
}
