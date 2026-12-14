//! Routes that put pack contents somewhere active: a project repo (`apply`) or the adapter
//! directory (`adapters/{id}/enable`).
use anvil_protocol::{ApplyPackRequest, ApplyPackResponse};
use anvil_spec::pack::PackError;
use anvil_spec::pack::apply::{ApplyOptions, apply_pack};
use anvil_spec::pack::manifest::PackManifest;
use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::packs::{find_pack, installed_dir};
use crate::{ApiError, AppState};

/// `POST /v1/packs/{name}/{version}/apply`. All or nothing; a differing file needs `force`,
/// otherwise the answer is 409 `{"error":"files differ","differing":[...]}` and nothing is written.
pub(crate) async fn apply(
    State(state): State<AppState>,
    AxumPath((name, version)): AxumPath<(String, String)>,
    Json(req): Json<ApplyPackRequest>,
) -> Result<Response, ApiError> {
    find_pack(&state, &name, &version)?;
    let project = state.store.get_project(&req.project_id)?;
    let dir = installed_dir(&state, &name, &version);
    let backup = state
        .data_dir
        .join("packs")
        .join(format!(".apply-{}", uuid::Uuid::new_v4()));
    let force = req.force;
    let res = tokio::task::spawn_blocking(move || {
        let manifest = PackManifest::parse(&std::fs::read(dir.join("pack.toml"))?)?;
        apply_pack(
            &dir.join("files"),
            &manifest,
            std::path::Path::new(&project.root_path),
            &backup,
            ApplyOptions {
                force,
                ..Default::default()
            },
        )
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    match res {
        Ok(written) => Ok(Json(ApplyPackResponse { written }).into_response()),
        Err(PackError::Differs(list)) => Ok((
            StatusCode::CONFLICT,
            Json(json!({ "error": "files differ", "differing": list })),
        )
            .into_response()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests;
