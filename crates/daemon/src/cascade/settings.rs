//! `GET/PUT /v1/cascade/settings` (merge patch; the store validates ranges).
use anvil_protocol::{CascadeSettings, CascadeSettingsPatch};
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;

use super::parse_json;
use crate::{ApiError, AppState};

pub(crate) async fn get(State(state): State<AppState>) -> Result<Json<CascadeSettings>, ApiError> {
    Ok(Json(state.store.cascade_settings()?))
}

pub(crate) async fn put(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<CascadeSettings>, ApiError> {
    let patch: CascadeSettingsPatch = parse_json(&body)?;
    if let Some(Some(id)) = &patch.oracle_engine
        && state.adapters.get(id).is_none()
    {
        return Err(ApiError::BadRequest(format!("unknown engine '{id}'")));
    }
    Ok(Json(state.store.update_cascade_settings(&patch)?))
}
