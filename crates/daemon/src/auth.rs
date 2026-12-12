//! Loopback hardening: a per-data-dir bearer token and a strict CORS allowlist.
//!
//! Any local process or web page can reach 127.0.0.1, so binding to loopback is not access
//! control. Clients must present the token stored in `<data_dir>/daemon.token`, which only
//! the owning OS user can read.
use std::io::Write;
use std::path::Path;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::AppState;

pub const TOKEN_FILE: &str = "daemon.token";

/// Reads `<data_dir>/daemon.token`, creating it with a fresh random token if missing or empty.
pub fn load_or_create_token(data_dir: &Path) -> std::io::Result<String> {
    let path = data_dir.join(TOKEN_FILE);
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let t = existing.trim();
        if !t.is_empty() {
            return Ok(t.to_string());
        }
        std::fs::remove_file(&path)?;
    }
    // Two v4 UUIDs = 244 random bits from the OS CSPRNG.
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    // ponytail: on Windows the file inherits the data dir's ACL. Under the user's profile
    // (the intended default) only that user and admins can read it; tighten with an explicit
    // owner-only DACL if data dirs in shared locations become a supported setup.
    let mut f = opts.open(&path)?;
    f.write_all(token.as_bytes())?;
    Ok(token)
}

/// Default allowlist: the daemon's own origin on loopback plus the Tauri shell.
pub fn default_origins(port: u16) -> Vec<String> {
    vec![
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
        "tauri://localhost".into(),
        "http://tauri.localhost".into(),
    ]
}

pub fn cors_layer(origins: &[String]) -> CorsLayer {
    let list: Vec<HeaderValue> = origins.iter().filter_map(|o| o.parse().ok()).collect();
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(list))
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn presented_token(req: &Request) -> Option<&str> {
    if let Some(t) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        return Some(t.trim());
    }
    // Browsers' EventSource and WebSocket cannot set headers, so the SSE stream and the
    // terminal socket also accept `?token=`.
    let path = req.uri().path();
    if path == "/v1/stream" || (path.starts_with("/v1/sessions/") && path.ends_with("/terminal")) {
        return req
            .uri()
            .query()?
            .split('&')
            .find_map(|kv| kv.strip_prefix("token="));
    }
    None
}

/// Rejects every request except `GET /v1/health` that lacks the daemon token.
pub async fn require_token(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let open = req.uri().path() == "/v1/health" || req.method() == Method::OPTIONS;
    let ok = presented_token(&req)
        .is_some_and(|t| constant_time_eq(t.as_bytes(), state.token.as_bytes()));
    if open || ok {
        return next.run(req).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(serde_json::json!({
            "error": format!("missing or invalid bearer token (see <data_dir>/{TOKEN_FILE})")
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_created_once_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let a = load_or_create_token(dir.path()).unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(load_or_create_token(dir.path()).unwrap(), a);
        std::fs::write(dir.path().join(TOKEN_FILE), "  \n").unwrap();
        let b = load_or_create_token(dir.path()).unwrap();
        assert_ne!(a, b);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(TOKEN_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn constant_time_eq_matches_only_equal() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
