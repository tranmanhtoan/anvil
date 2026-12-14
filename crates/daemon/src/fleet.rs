//! Fleet of remote `anvild` instances: registration, token files, status.
//!
//! Tokens of remote instances live in `<data_dir>/fleet-tokens.json` (mode 0600) and never
//! appear in a response, a log line or the browser.
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anvil_protocol::{
    CreateFleetInstanceRequest, FleetInstanceCreated, FleetInstancesResponse, FleetSessionBrief,
    FleetStatus, ResourcesResponse, Session,
};
use anvil_store::FleetRow;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use crate::turn::unix_now;
use crate::{ApiError, AppState};

const TOKEN_FILE: &str = "fleet-tokens.json";
const CA_MAX_BYTES: usize = 16 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const STATUS_TIMEOUT: Duration = Duration::from_secs(10);

pub struct FleetTokens {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FleetTokens {
    pub fn new(data_dir: &std::path::Path) -> Self {
        Self {
            path: data_dir.join(TOKEN_FILE),
            lock: Mutex::new(()),
        }
    }

    fn read(&self) -> BTreeMap<String, String> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub(crate) fn get(&self, id: &str) -> Option<String> {
        let _g = self.lock.lock().expect("fleet tokens");
        self.read().remove(id)
    }

    pub(crate) fn set(&self, id: &str, token: &str) -> std::io::Result<()> {
        let _g = self.lock.lock().expect("fleet tokens");
        let mut all = self.read();
        all.insert(id.to_string(), token.to_string());
        self.write(&all)
    }

    pub(crate) fn remove(&self, id: &str) -> std::io::Result<()> {
        let _g = self.lock.lock().expect("fleet tokens");
        let mut all = self.read();
        if all.remove(id).is_some() {
            self.write(&all)?;
        }
        Ok(())
    }

    /// Temp file with owner-only mode, then rename over the old file.
    fn write(&self, all: &BTreeMap<String, String>) -> std::io::Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&serde_json::to_vec(all).expect("serializable"))?;
        f.sync_all()?;
        std::fs::rename(&tmp, &self.path)
    }
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost")
        || h.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// `https://host[:port]`, or `http://` for loopback hosts or when `allow_plain_http` is set.
/// No userinfo, path, query or fragment. Returns the canonical `scheme://host[:port]`.
pub(crate) fn validate_base_url(raw: &str, allow_plain_http: bool) -> Result<String, String> {
    let url = url::Url::parse(raw.trim()).map_err(|e| format!("invalid base_url: {e}"))?;
    let host = url.host_str().filter(|h| !h.is_empty());
    let Some(host) = host else {
        return Err("base_url needs a host".into());
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err("base_url must not contain credentials".into());
    }
    if (url.path() != "/" && !url.path().is_empty())
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("base_url must be scheme://host[:port] with no path, query or fragment".into());
    }
    match url.scheme() {
        "https" => {}
        "http" if allow_plain_http || is_loopback_host(host) => {}
        "http" => {
            return Err(
                "http:// is allowed only for loopback hosts unless allow_plain_http is set".into(),
            );
        }
        other => return Err(format!("unsupported scheme '{other}'")),
    }
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{}://{host}{port}", url.scheme()))
}

fn validate_request(req: &CreateFleetInstanceRequest) -> Result<String, ApiError> {
    let bad = |m: &str| ApiError::BadRequest(m.to_string());
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(bad("name must be 1-64 characters"));
    }
    if !(16..=256).contains(&req.token.len())
        || !req.token.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return Err(bad("token must be 16-256 visible ASCII characters"));
    }
    if let Some(pem) = &req.ca_pem {
        if pem.len() > CA_MAX_BYTES {
            return Err(bad("ca_pem is larger than 16 KiB"));
        }
        let certs = reqwest::Certificate::from_pem_bundle(pem.as_bytes()).unwrap_or_default();
        if certs.is_empty() {
            return Err(bad("ca_pem is not a PEM certificate"));
        }
    }
    validate_base_url(&req.base_url, req.allow_plain_http).map_err(ApiError::BadRequest)
}

pub(crate) async fn create_instance(
    State(state): State<AppState>,
    Json(req): Json<CreateFleetInstanceRequest>,
) -> Result<(StatusCode, Json<FleetInstanceCreated>), ApiError> {
    let base_url = validate_request(&req)?;
    let name = req.name.trim().to_string();
    let inst = state.store.create_fleet_instance(
        &name,
        &base_url,
        req.ca_pem.as_deref(),
        req.allow_plain_http,
        unix_now(),
    )?;
    if let Err(e) = state.fleet_tokens.set(&inst.id, &req.token) {
        let _ = state.store.delete_fleet_instance(&inst.id);
        return Err(ApiError::Internal(format!("cannot store fleet token: {e}")));
    }
    Ok((
        StatusCode::CREATED,
        Json(FleetInstanceCreated {
            id: inst.id,
            name: inst.name,
            base_url: inst.base_url,
        }),
    ))
}

pub(crate) async fn list_instances(
    State(state): State<AppState>,
) -> Result<Json<FleetInstancesResponse>, ApiError> {
    Ok(Json(FleetInstancesResponse {
        instances: state.store.list_fleet_instances()?,
    }))
}

pub(crate) async fn delete_instance(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.store.delete_fleet_instance(&id)?;
    state
        .fleet_tokens
        .remove(&id)
        .map_err(|e| ApiError::Internal(format!("cannot update fleet tokens: {e}")))?;
    Ok(StatusCode::NO_CONTENT)
}

/// A client that never follows redirects and trusts `ca_pem` as an extra root.
pub(crate) fn client_for(row: &FleetRow) -> Result<reqwest::Client, ApiError> {
    let mut b = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT);
    if let Some(pem) = &row.ca_pem {
        let cert = reqwest::Certificate::from_pem(pem.as_bytes())
            .map_err(|e| ApiError::Internal(format!("stored ca_pem is unreadable: {e}")))?;
        b = b.add_root_certificate(cert);
    }
    b.build().map_err(|e| ApiError::Internal(e.to_string()))
}

async fn remote_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: String,
    token: &str,
) -> Result<T, String> {
    let resp = client
        .get(url)
        .bearer_auth(token)
        .timeout(STATUS_TIMEOUT)
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    if !resp.status().is_success() {
        return Err(format!("remote answered {}", resp.status()));
    }
    resp.json().await.map_err(|e| e.without_url().to_string())
}

pub(crate) async fn status(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<FleetStatus>, ApiError> {
    let row = state.store.get_fleet_instance(&id)?;
    let token = state.fleet_tokens.get(&id).unwrap_or_default();
    let client = client_for(&row)?;
    let base = &row.instance.base_url;
    let started = Instant::now();
    let health: Result<serde_json::Value, String> =
        remote_json(&client, format!("{base}/v1/health"), &token).await;
    let latency_ms = started.elapsed().as_millis() as u64;
    let health = match health {
        Ok(h) => h,
        Err(error) => {
            tracing::info!(instance = %row.instance.name, "fleet instance unreachable");
            return Ok(Json(FleetStatus {
                reachable: false,
                latency_ms,
                version: None,
                resources: None,
                sessions: None,
                pending_approvals: None,
                error: Some(error),
            }));
        }
    };
    let resources: Option<ResourcesResponse> =
        remote_json(&client, format!("{base}/v1/resources"), &token)
            .await
            .ok();
    let sessions: Option<Vec<Session>> =
        remote_json::<Vec<Session>>(&client, format!("{base}/v1/sessions"), &token)
            .await
            .ok();
    Ok(Json(FleetStatus {
        reachable: true,
        latency_ms,
        version: health
            .get("version")
            .and_then(|v| v.as_str())
            .map(String::from),
        pending_approvals: resources.as_ref().map(|r| r.pending_approvals),
        resources,
        sessions: sessions.map(|all| {
            all.into_iter()
                .map(|s| FleetSessionBrief {
                    id: s.id,
                    engine_id: s.engine_id,
                    status: s.status,
                })
                .collect()
        }),
        error: None,
    }))
}

#[cfg(test)]
mod tests;
