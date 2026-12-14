//! `GET /v1/resources`: a small health card for the machine the daemon runs on.
use std::sync::Mutex;
use std::time::Instant;

use anvil_protocol::{ApprovalStatus, ResourcesResponse, SessionStatus};
use axum::Json;
use axum::extract::State;
use sysinfo::System;

use crate::{ApiError, AppState};

/// Keeps one `System` so consecutive calls give a CPU delta.
pub struct ResourceMeter {
    started: Instant,
    sys: Mutex<(System, bool)>,
}

impl Default for ResourceMeter {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            sys: Mutex::new((System::new(), false)),
        }
    }
}

impl ResourceMeter {
    pub fn uptime_s(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// `(cpu_percent, total_mb, available_mb)`; CPU is unknown on the first call.
    fn sample(&self) -> (Option<f32>, Option<u64>, Option<u64>) {
        let mut guard = self.sys.lock().expect("sysinfo");
        let (sys, primed) = &mut *guard;
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let cpu = (*primed).then(|| sys.global_cpu_usage());
        *primed = true;
        let mb = |bytes: u64| (bytes > 0).then_some(bytes / 1_048_576);
        (cpu, mb(sys.total_memory()), mb(sys.available_memory()))
    }
}

pub(crate) async fn get_resources(
    State(state): State<AppState>,
) -> Result<Json<ResourcesResponse>, ApiError> {
    let (cpu_percent, mem_total_mb, mem_available_mb) = state.meter.sample();
    let running_sessions = state
        .store
        .list_sessions(None)?
        .iter()
        .filter(|s| s.status == SessionStatus::Running)
        .count() as u64;
    let pending_approvals = state
        .store
        .list_approvals(Some(ApprovalStatus::Pending))?
        .len() as u64;
    let tier = anvil_local_harness::device::tier_of(&state.device.snapshot());
    let device_tier = serde_json::to_value(tier)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    Ok(Json(ResourcesResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        uptime_s: state.meter.uptime_s(),
        cpu_percent,
        mem_total_mb,
        mem_available_mb,
        running_sessions,
        pending_approvals,
        device_tier,
    }))
}
