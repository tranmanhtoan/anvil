//! Brain Pack routes: import, inspect, list, delete, trust, key generation and pack knowledge
//! search. Export lives in `packs_export`, skills and apply in `packs_skills`.
use std::path::{Path, PathBuf};

use anvil_protocol::{
    AddTrustRequest, InspectResponse, InstallResponse, KeygenResponse, PackInfo, PackSkillState,
    SearchHit, SignerStatus, TrustedKeyInfo,
};
use anvil_spec::pack::install::{InstallOptions, inspect_pack, install_pack, pack_dir};
use anvil_spec::pack::knowledge::search_index;
use anvil_spec::pack::manifest::{PackManifest, valid_name, valid_version};
use anvil_spec::pack::sign::{fingerprint, parse_signer};
use anvil_spec::pack::{FileKeyStore, KeyStore, PackError, parse_skill};
use anvil_store::{PackRow, TrustedKey};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use chrono::Utc;
use serde::Deserialize;

use crate::{ApiError, AppState};

impl From<PackError> for ApiError {
    fn from(e: PackError) -> Self {
        match e {
            PackError::Invalid(m) => Self::BadRequest(m),
            e @ (PackError::Unsigned | PackError::BadSignature) => Self::BadRequest(e.to_string()),
            e @ PackError::Untrusted(_) => Self::Forbidden(e.to_string()),
            e @ PackError::TooLarge => Self::TooLarge(e.to_string()),
            PackError::Conflict(m) => Self::Conflict(m),
            e @ PackError::Differs(_) => Self::Conflict(e.to_string()),
            PackError::NotFound(m) => Self::NotFound(m),
            PackError::Internal(m) => Self::Internal(m),
        }
    }
}

/// Runs blocking pack work off the async runtime.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, PackError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(ApiError::from)
}

pub(crate) fn check_name_version(name: &str, version: &str) -> Result<(), ApiError> {
    if valid_name(name) && valid_version(version) {
        Ok(())
    } else {
        Err(ApiError::BadRequest("invalid pack name or version".into()))
    }
}

/// The installed pack's row, 404 when unknown.
pub(crate) fn find_pack(state: &AppState, name: &str, version: &str) -> Result<PackRow, ApiError> {
    check_name_version(name, version)?;
    Ok(state.store.get_pack(name, version)?)
}

pub(crate) fn installed_dir(state: &AppState, name: &str, version: &str) -> PathBuf {
    pack_dir(&state.data_dir, name, version)
}

#[derive(Deserialize)]
pub(crate) struct ImportQuery {
    trust_fingerprint: Option<String>,
}

pub(crate) async fn import(
    State(state): State<AppState>,
    Query(q): Query<ImportQuery>,
    body: Bytes,
) -> Result<(StatusCode, Json<InstallResponse>), ApiError> {
    let (store, data) = (state.store.clone(), state.data_dir.clone());
    let opts = InstallOptions {
        trust_fingerprint: q.trust_fingerprint,
        fault: None,
    };
    let done = blocking(move || install_pack(&store, &data, &body, &opts)).await?;
    tracing::info!(pack = %done.name, version = %done.version, "pack installed");
    Ok((
        StatusCode::CREATED,
        Json(InstallResponse {
            name: done.name,
            version: done.version,
            signer_fingerprint: done.fingerprint,
            newly_trusted: done.newly_trusted,
        }),
    ))
}

pub(crate) async fn inspect(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<InspectResponse>, ApiError> {
    let store = state.store.clone();
    let info = blocking(move || inspect_pack(&store, &body)).await?;
    Ok(Json(InspectResponse {
        name: info.name,
        version: info.version,
        description: info.description,
        signer: SignerStatus {
            fingerprint: info.fingerprint,
            trusted: info.trusted,
        },
        files: info.files,
        skills: info.skills,
    }))
}

/// Describes an installed pack from its stored manifest and the skill toggles.
fn pack_info(state: &AppState, row: &PackRow) -> Result<PackInfo, ApiError> {
    let dir = installed_dir(state, &row.name, &row.version);
    let bytes = std::fs::read(dir.join("pack.toml"))
        .map_err(|e| ApiError::Internal(format!("pack {} files are unreadable: {e}", row.name)))?;
    let manifest = PackManifest::parse(&bytes)?;
    let toggles = state.store.list_skill_toggles(&row.name, &row.version)?;
    let skills = toggles
        .into_iter()
        .map(|t| {
            let description =
                std::fs::read_to_string(dir.join("files/skills").join(&t.skill).join("SKILL.md"))
                    .ok()
                    .and_then(|text| parse_skill(&text, &t.skill).ok())
                    .map(|s| s.description)
                    .unwrap_or_default();
            PackSkillState {
                name: t.skill,
                description,
                enabled: t.enabled,
            }
        })
        .collect();
    let adapters = manifest
        .files
        .iter()
        .filter(|f| f.kind == "adapter")
        .filter_map(|f| {
            let raw = std::fs::read_to_string(dir.join("files").join(&f.path)).ok()?;
            Some(
                anvil_protocol::AdapterManifest::from_toml_str(&raw)
                    .ok()?
                    .id,
            )
        })
        .collect();
    Ok(PackInfo {
        name: row.name.clone(),
        version: row.version.clone(),
        description: manifest.description,
        signer_fingerprint: row.signer_fingerprint.clone(),
        installed_at: row.installed_at,
        skills,
        adapters,
    })
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<Vec<PackInfo>>, ApiError> {
    state
        .store
        .list_packs()?
        .iter()
        .map(|row| pack_info(&state, row))
        .collect::<Result<Vec<_>, _>>()
        .map(Json)
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    AxumPath((name, version)): AxumPath<(String, String)>,
) -> Result<StatusCode, ApiError> {
    find_pack(&state, &name, &version)?;
    state.store.delete_pack(&name, &version)?;
    let dir = installed_dir(&state, &name, &version);
    let _ = std::fs::remove_dir_all(&dir);
    if let Some(parent) = dir.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn list_trust(
    State(state): State<AppState>,
) -> Result<Json<Vec<TrustedKeyInfo>>, ApiError> {
    Ok(Json(
        state
            .store
            .list_trusted_keys()?
            .into_iter()
            .map(|k| TrustedKeyInfo {
                fingerprint: k.fingerprint,
                label: k.label,
                added_at: k.added_at,
            })
            .collect(),
    ))
}

pub(crate) async fn add_trust(
    State(state): State<AppState>,
    Json(req): Json<AddTrustRequest>,
) -> Result<(StatusCode, Json<TrustedKeyInfo>), ApiError> {
    let key = parse_signer(&req.public_key)?;
    if req.label.trim().is_empty() || req.label.chars().count() > 100 {
        return Err(ApiError::BadRequest(
            "label must be 1-100 characters".into(),
        ));
    }
    let row = TrustedKey {
        fingerprint: fingerprint(&key),
        public_key_b64: req.public_key,
        label: req.label,
        added_at: Utc::now().timestamp(),
    };
    state.store.add_trusted_key(&row)?;
    Ok((
        StatusCode::CREATED,
        Json(TrustedKeyInfo {
            fingerprint: row.fingerprint,
            label: row.label,
            added_at: row.added_at,
        }),
    ))
}

pub(crate) async fn remove_trust(
    State(state): State<AppState>,
    AxumPath(fp): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    state.store.remove_trusted_key(&fp)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn keygen(
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<KeygenResponse>), ApiError> {
    let data = state.data_dir.clone();
    let key = blocking(move || FileKeyStore::new(&data).create()).await?;
    Ok((
        StatusCode::CREATED,
        Json(KeygenResponse {
            fingerprint: fingerprint(&key.verifying_key()),
            public_key: anvil_spec::pack::sign::signer_string(&key.verifying_key()),
        }),
    ))
}

/// The signing key's public half, or `None` before `keygen`.
pub(crate) fn load_key(data_dir: &Path) -> Result<Option<anvil_spec::pack::SigningKey>, ApiError> {
    Ok(FileKeyStore::new(data_dir).load()?)
}

#[derive(Deserialize)]
pub(crate) struct SearchQuery {
    q: Option<String>,
    limit: Option<usize>,
}

pub(crate) async fn knowledge_search(
    State(state): State<AppState>,
    AxumPath((name, version)): AxumPath<(String, String)>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Vec<SearchHit>>, ApiError> {
    let text = q.q.unwrap_or_default();
    if !(1..=200).contains(&text.chars().count()) {
        return Err(ApiError::BadRequest("q must be 1-200 characters".into()));
    }
    let limit = q.limit.unwrap_or(10);
    if !(1..=50).contains(&limit) {
        return Err(ApiError::BadRequest("limit must be 1-50".into()));
    }
    find_pack(&state, &name, &version)?;
    let file = installed_dir(&state, &name, &version).join("files/knowledge/index.jsonl");
    if !file.is_file() {
        return Err(ApiError::NotFound(
            "this pack has no knowledge index".into(),
        ));
    }
    Ok(Json(
        blocking(move || search_index(&file, &text, limit)).await?,
    ))
}

#[cfg(test)]
pub(crate) mod tests;
