//! Pack skills: per-skill toggles and the per-session snapshot that feeds the local prompt.
use std::collections::BTreeMap;
use std::path::PathBuf;

use anvil_protocol::{SkillSummary, ToggleSkillRequest};
use anvil_spec::pack::parse_skill;
use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;

use crate::packs::{find_pack, installed_dir};
use crate::{ApiError, AppState};

/// `PUT /v1/packs/{name}/{version}/skills/{skill}`: flips one toggle. It changes the live set
/// only; sessions already created and waves already started keep their snapshot.
pub(crate) async fn toggle(
    State(state): State<AppState>,
    AxumPath((name, version, skill)): AxumPath<(String, String, String)>,
    Json(req): Json<ToggleSkillRequest>,
) -> Result<StatusCode, ApiError> {
    find_pack(&state, &name, &version)?;
    state
        .store
        .set_skill_enabled(&name, &version, &skill, req.enabled)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Enabled skills of all installed packs as the prompt shows them, sorted by name. A skill
/// whose stored file no longer parses is skipped with a warning. When two packs enable the same
/// name, the first pack by name and version wins.
pub(crate) fn live_skills(state: &AppState) -> Vec<SkillSummary> {
    let toggles = match state.store.enabled_skill_toggles() {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(error = %e, "cannot read pack skill toggles");
            return Vec::new();
        }
    };
    let mut out: BTreeMap<String, SkillSummary> = BTreeMap::new();
    for t in toggles {
        if out.contains_key(&t.skill) {
            continue;
        }
        let file = installed_dir(state, &t.pack_name, &t.pack_version)
            .join("files/skills")
            .join(&t.skill)
            .join("SKILL.md");
        let parsed = std::fs::read_to_string(&file)
            .map_err(|e| e.to_string())
            .and_then(|text| parse_skill(&text, &t.skill).map_err(|e| e.to_string()));
        match parsed {
            Ok(s) => {
                out.insert(
                    t.skill,
                    SkillSummary {
                        name: s.name,
                        description: s.description,
                    },
                );
            }
            Err(e) => {
                tracing::warn!(skill = %t.skill, error = %e, "skipping unreadable pack skill")
            }
        }
    }
    out.into_values().collect()
}

fn snapshot_file(state: &AppState, session_id: &str) -> PathBuf {
    state
        .data_dir
        .join("session-skills")
        .join(format!("{session_id}.json"))
}

/// Writes the session's snapshot (also when empty, so a later toggle cannot reach it).
pub(crate) fn save_session_skills(
    state: &AppState,
    session_id: &str,
    skills: &[SkillSummary],
) -> Result<(), ApiError> {
    let file = snapshot_file(state, session_id);
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(file.parent().expect("snapshot dir"))?;
        std::fs::write(
            &file,
            serde_json::to_vec(skills).map_err(std::io::Error::other)?,
        )
    };
    write().map_err(|e| ApiError::Internal(format!("cannot save the skill snapshot: {e}")))
}

/// The snapshot taken when the session (or its wave) started. Sessions with none (created
/// before packs existed) get no skills, which is the Phase 1 prompt.
pub(crate) fn session_skills(state: &AppState, session_id: &str) -> Vec<SkillSummary> {
    std::fs::read(snapshot_file(state, session_id))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// A forked or failed-over child keeps the source session's snapshot.
pub(crate) fn inherit_session_skills(
    state: &AppState,
    source_id: &str,
    child_id: &str,
) -> Result<(), ApiError> {
    save_session_skills(state, child_id, &session_skills(state, source_id))
}

#[cfg(test)]
mod tests;
