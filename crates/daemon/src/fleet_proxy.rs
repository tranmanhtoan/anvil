//! The fleet proxy: forwards a small allowlist of requests to a registered remote `anvild`.
//!
//! Everything the remote sees is rebuilt from validated pieces: the inbound path string,
//! query, `Authorization`, `Cookie` and `Host` are never forwarded.
use axum::body::Body;
use axum::extract::{OriginalUri, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde_json::json;

use crate::fleet::client_for;
use crate::{ApiError, AppState};

const MAX_POST_BODY: usize = 64 * 1024;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const PLAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const STREAMS: [&str; 2] = ["/v1/stream", "/v1/logs/stream"];

/// Why a request was refused before any network I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reject {
    /// 403: the path is not something the proxy will forward.
    Forbidden(&'static str),
    /// 400: an allowed path with a bad query value.
    BadRequest(String),
}

impl IntoResponse for Reject {
    fn into_response(self) -> Response {
        match self {
            Self::Forbidden(why) => ApiError::Forbidden(format!("not forwarded: {why}")),
            Self::BadRequest(m) => ApiError::BadRequest(m),
        }
        .into_response()
    }
}

/// `(method, pattern)`; `*` matches one segment of `[A-Za-z0-9_-]+`.
const ALLOWED: &[(&str, &str)] = &[
    ("GET", "/v1/health"),
    ("GET", "/v1/resources"),
    ("GET", "/v1/state"),
    ("GET", "/v1/stream"),
    ("GET", "/v1/sessions"),
    ("GET", "/v1/sessions/*/events"),
    ("GET", "/v1/sessions/*/diff"),
    ("GET", "/v1/approvals"),
    ("GET", "/v1/team/engines"),
    ("GET", "/v1/projects/*/knowledge/audit"),
    ("GET", "/v1/logs/stream"),
    ("POST", "/v1/approvals/*/resolve"),
    ("POST", "/v1/sessions/*/rewind"),
];

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

/// Decodes `%XX` exactly once. `None` for a bad escape or invalid UTF-8.
fn decode_once(raw: &str) -> Option<String> {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hi = hex(*b.get(i + 1)?)?;
            let lo = hex(*b.get(i + 2)?)?;
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn segment_ok(pattern: &str, segment: &str) -> bool {
    if pattern == "*" {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    } else {
        pattern == segment
    }
}

/// Whether `method path` (already normalized) is on the allowlist.
pub(crate) fn allowed(method: &Method, path: &str) -> bool {
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    ALLOWED.iter().any(|(m, pat)| {
        *m == method.as_str() && {
            let ps: Vec<&str> = pat.trim_start_matches('/').split('/').collect();
            ps.len() == segs.len() && ps.iter().zip(&segs).all(|(p, s)| segment_ok(p, s))
        }
    })
}

/// Validates the path exactly as received and returns the decoded path plus the filtered
/// query. See design 6.2 for the rules; `%252e` decodes once to `%2e` and then fails the
/// "still contains `%`" rule.
pub(crate) fn normalize(
    raw_path: &str,
    raw_query: Option<&str>,
) -> Result<(String, Vec<(String, String)>), Reject> {
    let lower = raw_path.to_ascii_lowercase();
    if lower.contains("%2f")
        || lower.contains("%5c")
        || lower.contains("%00")
        || raw_path.contains('\\')
    {
        return Err(Reject::Forbidden("encoded separator or backslash"));
    }
    let path = decode_once(raw_path).ok_or(Reject::Forbidden("invalid escape"))?;
    if path.contains(['%', '\\', '\0'])
        || path.contains("..")
        || path.contains("//")
        || path.ends_with('/')
        || !path.starts_with("/v1/")
    {
        return Err(Reject::Forbidden("path form"));
    }
    if path.split('/').skip(1).any(|s| s == ".") {
        return Err(Reject::Forbidden("dot segment"));
    }
    Ok((path, filter_query(raw_query)?))
}

fn filter_query(raw: Option<&str>) -> Result<Vec<(String, String)>, Reject> {
    let mut out: Vec<(String, String)> = Vec::new();
    for pair in raw.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let bad = |m: &str| Reject::BadRequest(m.to_string());
        let key = decode_once(k).ok_or_else(|| bad("invalid query escape"))?;
        if !matches!(key.as_str(), "level" | "limit" | "since")
            || out.iter().any(|(k, _)| *k == key)
        {
            continue;
        }
        let val = decode_once(v).ok_or_else(|| bad("invalid query escape"))?;
        let valid = match key.as_str() {
            "level" => matches!(val.as_str(), "info" | "warn" | "error"),
            "limit" => {
                val.parse::<u32>().is_ok_and(|n| n <= 200)
                    && val.bytes().all(|b| b.is_ascii_digit())
            }
            _ => !val.is_empty() && val.len() <= 18 && val.bytes().all(|b| b.is_ascii_digit()),
        };
        if !valid {
            return Err(bad(&format!("invalid value for '{key}'")));
        }
        out.push((key, val));
    }
    Ok(out)
}

fn remote_error(status: StatusCode, msg: &str) -> Response {
    (status, axum::Json(json!({ "error": msg }))).into_response()
}

/// `ANY /v1/fleet/{id}/proxy/{*path}`. Reads the raw URI, not `Path<String>`, because axum
/// percent-decodes the extractor before the handler can see an encoded `..`.
pub(crate) async fn proxy(
    State(state): State<AppState>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> Response {
    let Some(rest) = uri.path().strip_prefix("/v1/fleet/") else {
        return Reject::Forbidden("path prefix").into_response();
    };
    let Some((id, tail)) = rest.split_once('/') else {
        return Reject::Forbidden("path prefix").into_response();
    };
    let Some(raw_path) = tail.strip_prefix("proxy") else {
        return Reject::Forbidden("path prefix").into_response();
    };
    let (path, query) = match normalize(raw_path, uri.query()) {
        Ok(v) => v,
        Err(r) => return r.into_response(),
    };
    let method = req.method().clone();
    if !allowed(&method, &path) {
        return Reject::Forbidden("not on the allowlist").into_response();
    }
    let row = match state.store.get_fleet_instance(id) {
        Ok(r) => r,
        Err(e) => return ApiError::from(e).into_response(),
    };
    let Some(token) = state.fleet_tokens.get(id) else {
        return ApiError::Internal("fleet token missing".into()).into_response();
    };
    let client = match client_for(&row) {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    let content_type = req.headers().get(header::CONTENT_TYPE).cloned();
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), MAX_POST_BODY).await {
            Ok(b) => Some(b),
            Err(_) => {
                return remote_error(StatusCode::PAYLOAD_TOO_LARGE, "request body over 64 KiB");
            }
        }
    } else {
        None
    };
    let mut url = format!("{}{}", row.instance.base_url, path);
    if !query.is_empty() {
        let q: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
        url = format!("{url}?{}", q.join("&"));
    }
    let streaming = STREAMS.contains(&path.as_str());
    let mut out = client.request(method, url).bearer_auth(&token);
    if !streaming {
        out = out.timeout(PLAIN_TIMEOUT);
    }
    if let Some(ct) = content_type {
        out = out.header(header::CONTENT_TYPE, ct);
    }
    if let Some(b) = body {
        out = out.body(b);
    }
    let resp = match out.send().await {
        Ok(r) => r,
        Err(_) => return remote_error(StatusCode::BAD_GATEWAY, "remote unreachable"),
    };
    relay(resp, streaming).await
}

async fn relay(resp: reqwest::Response, streaming: bool) -> Response {
    if resp.status().is_redirection() {
        return remote_error(StatusCode::BAD_GATEWAY, "remote redirected");
    }
    let status = resp.status();
    let ct: Option<HeaderValue> = resp.headers().get(header::CONTENT_TYPE).cloned();
    let build = |body: Body| {
        let mut r = Response::new(body);
        *r.status_mut() = status;
        if let Some(ct) = &ct {
            r.headers_mut().insert(header::CONTENT_TYPE, ct.clone());
        }
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        r
    };
    if streaming && status.is_success() {
        return build(Body::from_stream(resp.bytes_stream()));
    }
    if resp
        .content_length()
        .is_some_and(|n| n > MAX_RESPONSE as u64)
    {
        return remote_error(StatusCode::BAD_GATEWAY, "remote response too large");
    }
    let mut buf = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return remote_error(StatusCode::BAD_GATEWAY, "remote unreachable");
        };
        if buf.len() + chunk.len() > MAX_RESPONSE {
            return remote_error(StatusCode::BAD_GATEWAY, "remote response too large");
        }
        buf.extend_from_slice(&chunk);
    }
    build(Body::from(buf))
}

#[cfg(test)]
mod tests;
