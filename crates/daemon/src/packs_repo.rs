//! Routes that put pack contents somewhere active: a project repo (`apply`) or the adapter
//! directory (`adapters/{id}/enable`).
use anvil_protocol::{
    AdapterManifest, ApplyPackRequest, ApplyPackResponse, EnableAdapterRequest,
    EnableAdapterResponse,
};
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

/// `POST .../adapters/{id}/enable`. Pack adapters are templates that can name a binary to run,
/// so they stay inactive until the user confirms. Confirming copies the file to
/// `<data_dir>/user-adapters/`, which anvild reads at its next start.
pub(crate) async fn enable_adapter(
    State(state): State<AppState>,
    AxumPath((name, version, id)): AxumPath<(String, String, String)>,
    body: Option<Json<EnableAdapterRequest>>,
) -> Result<Json<EnableAdapterResponse>, ApiError> {
    find_pack(&state, &name, &version)?;
    let confirm = body.is_some_and(|b| b.confirm);
    let dir = installed_dir(&state, &name, &version);
    let manifest = PackManifest::parse(
        &std::fs::read(dir.join("pack.toml")).map_err(|e| ApiError::Internal(e.to_string()))?,
    )?;
    let found = manifest
        .files
        .iter()
        .filter(|f| f.kind == "adapter")
        .find_map(|f| {
            let raw = std::fs::read_to_string(dir.join("files").join(&f.path)).ok()?;
            let m = AdapterManifest::from_toml_str(&raw).ok()?;
            (m.id == id).then_some((raw, m))
        });
    let Some((raw, adapter)) = found else {
        return Err(ApiError::NotFound(format!(
            "pack {name} has no adapter '{id}'"
        )));
    };
    let command = adapter.binary.as_ref().map_or_else(
        || format!("(no binary; transport {:?})", adapter.transport),
        |b| {
            format!("{} {}", b.command, b.args.join(" "))
                .trim_end()
                .to_string()
        },
    );
    let target = state
        .data_dir
        .join("user-adapters")
        .join(format!("{id}.adapter.toml"));
    if state.adapters.get(&id).is_some() || target.exists() {
        return Err(ApiError::Conflict(format!(
            "an adapter with id '{id}' already exists"
        )));
    }
    if !confirm {
        return Ok(Json(EnableAdapterResponse {
            adapter_id: id,
            enabled: false,
            command,
            message: "not enabled: this adapter would run the command above; confirm to enable"
                .into(),
        }));
    }
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(target.parent().expect("user-adapters dir"))?;
        std::fs::write(&target, raw)
    };
    write().map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(Json(EnableAdapterResponse {
        adapter_id: id,
        enabled: true,
        command,
        message: "enabled; restart anvild to load it".into(),
    }))
}

#[cfg(test)]
mod tests;
