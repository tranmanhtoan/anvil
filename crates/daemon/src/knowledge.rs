//! Knowledge audit routes: index a project, read the report, search the kept chunks.
use std::path::PathBuf;

use anvil_context::index::run_index;
use anvil_context::provenance::{CombinedSource, GitProvenance, load_extra_patterns};
use anvil_protocol::{AuditReport, IndexAccepted, IndexParams, IndexRequest, SearchHit};
use anvil_store::RunSummary;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;

use crate::{ApiError, AppState};

const MIN_RANGE: (u32, u32) = (20, 2_000);
const MAX_RANGE: (u32, u32) = (200, 8_000);
const DEFAULT_LIMIT: usize = 10;

fn params_from(req: IndexRequest) -> Result<IndexParams, ApiError> {
    let d = IndexParams::default();
    let p = IndexParams {
        include_ai: req.include_ai.unwrap_or(d.include_ai),
        min_chunk_chars: req.min_chunk_chars.unwrap_or(d.min_chunk_chars),
        max_chunk_chars: req.max_chunk_chars.unwrap_or(d.max_chunk_chars),
    };
    if !(MIN_RANGE.0..=MIN_RANGE.1).contains(&p.min_chunk_chars) {
        return Err(ApiError::BadRequest(format!(
            "min_chunk_chars must be {}-{}",
            MIN_RANGE.0, MIN_RANGE.1
        )));
    }
    if !(MAX_RANGE.0..=MAX_RANGE.1).contains(&p.max_chunk_chars) {
        return Err(ApiError::BadRequest(format!(
            "max_chunk_chars must be {}-{}",
            MAX_RANGE.0, MAX_RANGE.1
        )));
    }
    if p.min_chunk_chars >= p.max_chunk_chars {
        return Err(ApiError::BadRequest(
            "min_chunk_chars must be smaller than max_chunk_chars".into(),
        ));
    }
    Ok(p)
}

/// The indexing work itself; runs on a blocking thread.
fn index_blocking(
    state: &AppState,
    project_id: &str,
    root: PathBuf,
    run_id: &str,
    params: &IndexParams,
) -> Result<(), String> {
    #[cfg(test)]
    let injected = state.source_override.lock().unwrap().clone();
    #[cfg(not(test))]
    let injected: Option<std::sync::Arc<dyn anvil_context::provenance::ProvenanceSource>> = None;
    let source: std::sync::Arc<dyn anvil_context::provenance::ProvenanceSource> = match injected {
        Some(s) => s,
        None => {
            let ledger = state
                .store
                .ledger_for_project(project_id)
                .map_err(|e| e.to_string())?;
            let extra = load_extra_patterns(&state.data_dir);
            std::sync::Arc::new(CombinedSource {
                git: Some(GitProvenance::new(&root, &extra)),
                ledger,
            })
        }
    };
    let out = run_index(&root, params, &*source).map_err(|e| e.to_string())?;
    let summary = RunSummary {
        counts: out.counts,
        files_scanned: out.files_scanned,
        files_skipped: out.files_skipped,
        git_available: out.git_available,
        head_commit: out.head_commit,
    };
    state
        .store
        .complete_knowledge_run(run_id, &out.records, &summary)
        .map_err(|e| e.to_string())
}

/// `POST /v1/projects/{id}/knowledge/index`: starts a run and answers 202 at once.
pub(crate) async fn start_index(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<IndexAccepted>), ApiError> {
    let req: IndexRequest = if body.is_empty() {
        IndexRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::BadRequest(format!("invalid index request: {e}")))?
    };
    let params = params_from(req)?;
    let project = state.store.get_project(&project_id)?;
    let run_id = state.store.begin_knowledge_run(&project_id, &params)?;
    let st = state.clone();
    let rid = run_id.clone();
    tokio::spawn(async move {
        let work = {
            let (st, rid) = (st.clone(), rid.clone());
            tokio::task::spawn_blocking(move || {
                index_blocking(
                    &st,
                    &project_id,
                    PathBuf::from(project.root_path),
                    &rid,
                    &params,
                )
            })
        };
        let error = match work.await {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e,
            Err(join) => format!("indexing task crashed: {join}"),
        };
        tracing::warn!(run = %rid, "knowledge index failed: {error}");
        if let Err(e) = st.store.fail_knowledge_run(&rid, &error) {
            tracing::warn!(run = %rid, "could not record the failed run: {e}");
        }
    });
    Ok((StatusCode::ACCEPTED, Json(IndexAccepted { run_id })))
}

#[derive(Deserialize)]
pub(crate) struct AuditQuery {
    run_id: Option<String>,
}

pub(crate) async fn audit(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<AuditReport>, ApiError> {
    state.store.get_project(&project_id)?;
    state
        .store
        .latest_report(&project_id, q.run_id.as_deref())?
        .map(Json)
        .ok_or_else(|| ApiError::NotFound("no knowledge index run yet".into()))
}

pub(crate) async fn runs(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
) -> Result<Json<Vec<AuditReport>>, ApiError> {
    state.store.get_project(&project_id)?;
    Ok(Json(state.store.list_runs(&project_id)?))
}

#[derive(Deserialize)]
pub(crate) struct SearchQuery {
    q: Option<String>,
    limit: Option<usize>,
    include_ai: Option<bool>,
}

pub(crate) async fn search(
    State(state): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Vec<SearchHit>>, ApiError> {
    let text = q.q.unwrap_or_default();
    let chars = text.chars().count();
    if !(1..=200).contains(&chars) {
        return Err(ApiError::BadRequest("q must be 1-200 characters".into()));
    }
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=50).contains(&limit) {
        return Err(ApiError::BadRequest("limit must be 1-50".into()));
    }
    state.store.get_project(&project_id)?;
    Ok(Json(state.store.search_knowledge(
        &project_id,
        &text,
        limit,
        q.include_ai.unwrap_or(false),
    )?))
}

#[cfg(test)]
mod tests;
