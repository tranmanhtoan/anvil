//! Loopback hardening: a per-data-dir bearer token and a strict CORS allowlist.
//!
//! Any local process or web page can reach 127.0.0.1, so binding to loopback is not access
//! control. Clients must present the token stored in `<data_dir>/daemon.token`, which only
//! the owning OS user can read.
use std::io::Write;
use std::path::Path;

use axum::extract::{MatchedPath, Request, State};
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

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Who a request is acting as. `Admin` is the root `daemon.token` or an admin API token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Principal {
    Admin,
    Viewer,
}

/// How the viewer gate treats a route pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RouteClass {
    /// `GET`/`HEAD` allowed for a viewer; every other method needs an admin.
    ViewerOk,
    AdminOnly,
    /// Outside bearer auth (`/mcp/{key}` has its own key, `/.well-known`).
    Public,
}

use RouteClass::{AdminOnly, Public, ViewerOk};

/// Every route pattern registered in `build_router`. A pattern missing here is `AdminOnly`.
/// A source-scan test keeps this table and the router in step.
pub(crate) const ROUTES: &[(&str, RouteClass)] = &[
    ("/v1/health", ViewerOk),
    ("/v1/adapters", ViewerOk),
    ("/v1/adapters/health", AdminOnly),
    ("/v1/preflight", AdminOnly),
    ("/v1/state", ViewerOk),
    ("/v1/stream", ViewerOk),
    ("/v1/approvals", ViewerOk),
    ("/v1/approvals/{id}/resolve", AdminOnly),
    ("/v1/projects", ViewerOk),
    ("/v1/projects/open", AdminOnly),
    ("/v1/projects/{id}", AdminOnly),
    ("/v1/sessions", ViewerOk),
    ("/v1/sessions/{id}/events", ViewerOk),
    ("/v1/sessions/{id}/turn", AdminOnly),
    ("/v1/sessions/{id}/gate", AdminOnly),
    ("/v1/cascade/settings", ViewerOk),
    ("/v1/projects/{id}/gate", ViewerOk),
    ("/v1/projects/{id}/gate/baseline", AdminOnly),
    ("/v1/sessions/{id}/rewind", AdminOnly),
    ("/v1/sessions/{id}/fork", AdminOnly),
    ("/v1/sessions/{id}/apply", AdminOnly),
    ("/v1/sessions/{id}/diff", ViewerOk),
    ("/v1/sessions/{id}/disk", AdminOnly),
    ("/v1/sessions/{id}/discard", AdminOnly),
    ("/v1/sessions/{id}/terminal", AdminOnly),
    ("/v1/settings", AdminOnly),
    ("/v1/specs", ViewerOk),
    ("/v1/specs/scan", AdminOnly),
    ("/v1/specs/{id}/run-wave", AdminOnly),
    ("/v1/ask", AdminOnly),
    ("/v1/current", ViewerOk),
    ("/v1/projects/{id}/knowledge/index", AdminOnly),
    ("/v1/projects/{id}/knowledge/audit", ViewerOk),
    ("/v1/projects/{id}/knowledge/runs", ViewerOk),
    ("/v1/projects/{id}/knowledge/search", ViewerOk),
    ("/v1/device", ViewerOk),
    ("/v1/device/chain", AdminOnly),
    ("/v1/team/engines", ViewerOk),
    ("/v1/team/roster/{engine}", AdminOnly),
    ("/v1/team/engines/{engine}/reset-health", AdminOnly),
    ("/v1/team/failovers", ViewerOk),
    ("/v1/team/settings", AdminOnly),
    ("/v1/team/stats", AdminOnly),
    ("/v1/route/suggest", AdminOnly),
    ("/v1/mcp", AdminOnly),
    ("/v1/mcp/servers", AdminOnly),
    ("/v1/mcp/servers/{name}", AdminOnly),
    ("/v1/mcp/servers/{name}/login", AdminOnly),
    ("/v1/mcp/servers/{name}/logout", AdminOnly),
    ("/v1/mcp/always-allowed/remove", AdminOnly),
    ("/v1/auth/whoami", ViewerOk),
    ("/v1/auth/tokens", AdminOnly),
    ("/v1/auth/tokens/{id}", AdminOnly),
    ("/v1/resources", ViewerOk),
    ("/v1/logs/stream", ViewerOk),
    ("/v1/packs", AdminOnly),
    ("/v1/packs/export", AdminOnly),
    ("/v1/packs/import", AdminOnly),
    ("/v1/packs/inspect", AdminOnly),
    ("/v1/packs/keygen", AdminOnly),
    ("/v1/packs/trust", AdminOnly),
    ("/v1/packs/trust/{fingerprint}", AdminOnly),
    ("/v1/packs/{name}/{version}", AdminOnly),
    ("/v1/packs/{name}/{version}/knowledge/search", AdminOnly),
    ("/v1/packs/{name}/{version}/skills/{skill}", AdminOnly),
    ("/v1/packs/{name}/{version}/apply", AdminOnly),
    ("/v1/packs/{name}/{version}/adapters/{id}/enable", AdminOnly),
    ("/v1/fleet/instances", AdminOnly),
    ("/v1/fleet/instances/{id}", AdminOnly),
    ("/v1/fleet/instances/{id}/status", AdminOnly),
    ("/v1/fleet/{id}/proxy/{*path}", AdminOnly),
    ("/mcp/{key}", Public),
    ("/.well-known/{*rest}", Public),
];

fn class_of(pattern: Option<&str>) -> RouteClass {
    pattern
        .and_then(|p| ROUTES.iter().find(|(r, _)| *r == p))
        .map_or(AdminOnly, |(_, c)| *c)
}

/// The viewer gate: allowed only on `ViewerOk` patterns with a read method.
pub(crate) fn viewer_allowed(pattern: Option<&str>, method: &Method) -> bool {
    class_of(pattern) == ViewerOk && (method == Method::GET || method == Method::HEAD)
}

/// Streams that browsers open without being able to set headers. The token is resolved for
/// any method on these paths, so a viewer `POST` is authenticated and then refused (403) by
/// the gate; on every other path a query token is ignored (401).
fn accepts_query_token(path: &str) -> bool {
    path == "/v1/stream"
        || path == "/v1/logs/stream"
        || (path.starts_with("/v1/sessions/") && path.ends_with("/terminal"))
}

/// Lowercase hex SHA-256, the only form in which a token is stored.
pub(crate) fn sha256_hex(token: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    Sha256::digest(token.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Matches the presented token against the root token, then against `api_tokens`.
/// The `?token=` fallback applies only to the stream routes.
pub(crate) fn resolve_principal(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    query: Option<&str>,
    path: &str,
) -> Option<Principal> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .or_else(|| {
            accepts_query_token(path)
                .then(|| query?.split('&').find_map(|kv| kv.strip_prefix("token=")))
                .flatten()
        })?;
    if constant_time_eq(token.as_bytes(), state.token.as_bytes()) {
        return Some(Principal::Admin);
    }
    let now = chrono::Utc::now().timestamp();
    match state.store.resolve_token(&sha256_hex(token), now) {
        Ok(Some(anvil_protocol::TokenScope::Admin)) => Some(Principal::Admin),
        Ok(Some(anvil_protocol::TokenScope::Viewer)) => Some(Principal::Viewer),
        _ => None,
    }
}

/// True for loopback peers. A request without peer information (an in-process test server)
/// counts as loopback only when `trust_unknown` is set.
pub fn is_loopback_peer(peer: Option<std::net::SocketAddr>, trust_unknown: bool) -> bool {
    match peer {
        Some(addr) => addr.ip().to_canonical().is_loopback(),
        None => trust_unknown,
    }
}

fn error(status: StatusCode, message: String) -> Response {
    (status, axum::Json(serde_json::json!({ "error": message }))).into_response()
}

/// Rejects every request except `GET /v1/health` that lacks a valid token, and requests a
/// `viewer` token may not make. The gate keys on the matched route pattern, never the raw URI.
pub async fn require_token(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path == "/v1/health" || req.method() == Method::OPTIONS {
        return next.run(req).await;
    }
    let principal = resolve_principal(&state, req.headers(), req.uri().query(), path);
    match principal {
        None => error(
            StatusCode::UNAUTHORIZED,
            format!("missing or invalid bearer token (see <data_dir>/{TOKEN_FILE})"),
        ),
        Some(Principal::Viewer) => {
            let pattern = req
                .extensions()
                .get::<MatchedPath>()
                .map(|m| m.as_str().to_string());
            if !viewer_allowed(pattern.as_deref(), req.method()) {
                return error(
                    StatusCode::FORBIDDEN,
                    "this token is read-only; an admin token is needed".into(),
                );
            }
            req.extensions_mut().insert(Principal::Viewer);
            next.run(req).await
        }
        Some(Principal::Admin) => {
            req.extensions_mut().insert(Principal::Admin);
            next.run(req).await
        }
    }
}

#[cfg(test)]
mod route_tests;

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
