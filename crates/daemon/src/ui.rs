//! Static delivery of the built web UI (`--ui-dir`). The only unauthenticated content.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::AppState;

/// `GET`/`HEAD` for paths outside `/v1` and `/mcp`: a file under the UI dir, else `index.html`.
/// `ServeDir` rejects `..` and percent-encoded separators, so nothing outside the dir is read.
pub(crate) async fn serve(State(state): State<AppState>, req: Request) -> Response {
    let path = req.uri().path();
    let api =
        path == "/v1" || path.starts_with("/v1/") || path == "/mcp" || path.starts_with("/mcp/");
    let read = req.method() == Method::GET || req.method() == Method::HEAD;
    let Some(dir) = state.ui_dir.clone().filter(|_| !api && read) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    ui_service(&dir)
        .oneshot(req.map(Body::new))
        .await
        .map_or_else(
            |_| StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            IntoResponse::into_response,
        )
}

fn ui_service(dir: &Arc<PathBuf>) -> ServeDir<ServeFile> {
    ServeDir::new(Path::new(dir.as_path())).fallback(ServeFile::new(dir.join("index.html")))
}

#[cfg(test)]
mod tests;
