//! Phase 2b cascade router: gate configuration, gate execution and the HTTP surface.
use axum::body::Bytes;
use serde::de::DeserializeOwned;

use crate::{ApiError, AppState};

pub mod baseline;
pub mod cancel;
pub mod detect;
pub mod gate_cfg;
pub mod gate_env;
pub mod gate_routes;
pub mod gate_runner;
#[cfg(test)]
mod gate_runner_tests;
pub mod settings;
#[cfg(test)]
mod tests;

/// Parses a request body, answering 400 (not axum's 422) for every malformed input.
pub(crate) fn parse_json<T: DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|e| ApiError::BadRequest(format!("invalid body: {e}")))
}

/// First line of every route that would remove or rewrite a session directory while a cascade
/// run (and its gate process) uses it (REQ-P2B-3.12).
pub(crate) fn guard_no_running_cascade(state: &AppState, session_id: &str) -> Result<(), ApiError> {
    if state.store.has_running_cascade(session_id)? {
        return Err(ApiError::Conflict("cascade running".into()));
    }
    Ok(())
}
