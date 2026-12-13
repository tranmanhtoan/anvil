//! OAuth 2.1 for remote MCP servers: protected-resource and authorization-server discovery,
//! dynamic client registration, PKCE (S256) with a loopback redirect, token refresh. The
//! sign-in happens in the user's own browser; tokens are the user's own and stay on this
//! machine (`<data dir>/mcp/<server>.json`, owner-only on Unix).
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::{McpError, TokenSource};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Saved {
    client_id: String,
    token_endpoint: String,
    resource: String,
    access_token: String,
    refresh_token: Option<String>,
    /// Unix seconds; 0 when the server did not say.
    expires_at: u64,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .expect("http client")
}

#[derive(Clone)]
pub struct OAuthStore {
    dir: PathBuf,
}

impl OAuthStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.json"))
    }

    fn load(&self, name: &str) -> Option<Saved> {
        serde_json::from_slice(&std::fs::read(self.path(name)).ok()?).ok()
    }

    fn save(&self, name: &str, saved: &Saved) -> Result<(), McpError> {
        let io = |e: std::io::Error| McpError::Protocol(format!("cannot save the login: {e}"));
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        let path = self.path(name);
        let bytes = serde_json::to_vec_pretty(saved).expect("serializable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)
                .map_err(io)?;
            std::io::Write::write_all(&mut f, &bytes).map_err(io)?;
        }
        #[cfg(not(unix))]
        std::fs::write(&path, bytes).map_err(io)?;
        Ok(())
    }

    pub fn is_signed_in(&self, name: &str) -> bool {
        self.load(name).is_some()
    }

    pub fn sign_out(&self, name: &str) {
        let _ = std::fs::remove_file(self.path(name));
    }

    /// A token source for the server called `name`.
    pub fn source(&self, name: &str) -> Arc<dyn TokenSource> {
        Arc::new(Source {
            store: self.clone(),
            name: name.into(),
        })
    }
}

struct Source {
    store: OAuthStore,
    name: String,
}

#[async_trait]
impl TokenSource for Source {
    async fn token(&self, force_refresh: bool) -> Result<Option<String>, McpError> {
        let Some(saved) = self.store.load(&self.name) else {
            return Ok(None);
        };
        let fresh = saved.expires_at == 0 || saved.expires_at > now() + 30;
        if fresh && !force_refresh {
            return Ok(Some(saved.access_token));
        }
        let Some(refresh) = saved.refresh_token.clone() else {
            return Err(McpError::NeedsLogin(format!(
                "{}: login expired",
                self.name
            )));
        };
        let res = http()
            .post(&saved.token_endpoint)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh.as_str()),
                ("client_id", saved.client_id.as_str()),
                ("resource", saved.resource.as_str()),
            ])
            .send()
            .await?;
        if !res.status().is_success() {
            return Err(McpError::NeedsLogin(format!(
                "{}: login expired",
                self.name
            )));
        }
        let t: Value = res.json().await?;
        let updated = apply_token(&saved, &t)?;
        self.store.save(&self.name, &updated)?;
        Ok(Some(updated.access_token))
    }
}

fn apply_token(base: &Saved, t: &Value) -> Result<Saved, McpError> {
    let access = t["access_token"]
        .as_str()
        .ok_or_else(|| McpError::Protocol("token response has no access_token".into()))?;
    Ok(Saved {
        access_token: access.to_string(),
        refresh_token: t["refresh_token"]
            .as_str()
            .map(String::from)
            .or_else(|| base.refresh_token.clone()),
        expires_at: t["expires_in"].as_u64().map_or(0, |s| now() + s),
        ..base.clone()
    })
}

/// A login in progress: open `authorize_url` in a browser, then await [`OAuthFlow::finish`].
pub struct OAuthFlow {
    pub authorize_url: String,
    listener: TcpListener,
    state: String,
    verifier: String,
    redirect: String,
    client_id: String,
    token_endpoint: String,
    resource: String,
    store: OAuthStore,
    name: String,
}

fn random_token() -> String {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(bytes)
}

async fn get_json(c: &reqwest::Client, url: &str) -> Option<Value> {
    let res = c.get(url).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json().await.ok()
}

/// RFC 8414/9728 well-known URL: the well-known segment goes between host and path.
fn well_known(base: &str, kind: &str) -> Option<String> {
    let u = url::Url::parse(base).ok()?;
    let path = u.path().trim_end_matches('/');
    Some(format!(
        "{}://{}/.well-known/{kind}{path}",
        u.scheme(),
        u.host_str()?.to_string() + &u.port().map(|p| format!(":{p}")).unwrap_or_default()
    ))
}

/// Starts a login for the server at `server_url`. Nothing is saved until `finish` succeeds.
pub async fn begin_login(
    store: &OAuthStore,
    name: &str,
    server_url: &str,
) -> Result<OAuthFlow, McpError> {
    let c = http();
    let proto = well_known(server_url, "oauth-protected-resource")
        .ok_or_else(|| McpError::Protocol("bad server url".into()))?;
    let resource_meta = get_json(&c, &proto).await.unwrap_or_else(|| json!({}));
    let issuer = resource_meta["authorization_servers"][0]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| {
            let u = url::Url::parse(server_url).expect("checked above");
            u.origin().ascii_serialization()
        });
    let mut meta = None;
    for kind in ["oauth-authorization-server", "openid-configuration"] {
        if let Some(url) = well_known(&issuer, kind)
            && let Some(m) = get_json(&c, &url).await
        {
            meta = Some(m);
            break;
        }
    }
    let meta = meta.ok_or_else(|| McpError::Protocol(format!("no OAuth metadata at {issuer}")))?;
    let field = |k: &str| {
        meta[k]
            .as_str()
            .map(String::from)
            .ok_or_else(|| McpError::Protocol(format!("OAuth metadata lacks {k}")))
    };
    let (auth_ep, token_ep) = (field("authorization_endpoint")?, field("token_endpoint")?);
    let reg_ep = field("registration_endpoint")?;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| McpError::Http(e.to_string()))?;
    let port = listener
        .local_addr()
        .map_err(|e| McpError::Http(e.to_string()))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/callback");

    let reg = c
        .post(&reg_ep)
        .json(&json!({
            "client_name": "Anvil",
            "redirect_uris": [redirect],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        }))
        .send()
        .await?;
    if !reg.status().is_success() {
        return Err(McpError::Http(format!(
            "client registration refused ({})",
            reg.status()
        )));
    }
    let reg: Value = reg.json().await?;
    let client_id = reg["client_id"]
        .as_str()
        .ok_or_else(|| McpError::Protocol("registration returned no client_id".into()))?
        .to_string();

    let verifier = random_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_token();
    let scope = resource_meta["scopes_supported"].as_array().map(|a| {
        a.iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ")
    });
    let mut auth = url::Url::parse(&auth_ep).map_err(|e| McpError::Protocol(e.to_string()))?;
    {
        let mut q = auth.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("resource", server_url);
        if let Some(s) = scope.filter(|s| !s.is_empty()) {
            q.append_pair("scope", &s);
        }
    }
    Ok(OAuthFlow {
        authorize_url: auth.to_string(),
        listener,
        state,
        verifier,
        redirect,
        client_id,
        token_endpoint: token_ep,
        resource: server_url.to_string(),
        store: store.clone(),
        name: name.to_string(),
    })
}

impl OAuthFlow {
    /// Waits for the browser to come back to the loopback address (5 minutes), swaps the code
    /// for tokens and saves them.
    pub async fn finish(self) -> Result<(), McpError> {
        let code = tokio::time::timeout(LOGIN_TIMEOUT, self.wait_for_code())
            .await
            .map_err(|_| McpError::Protocol("sign-in timed out".into()))??;
        let res = http()
            .post(&self.token_endpoint)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", self.redirect.as_str()),
                ("client_id", self.client_id.as_str()),
                ("code_verifier", self.verifier.as_str()),
                ("resource", self.resource.as_str()),
            ])
            .send()
            .await?;
        if !res.status().is_success() {
            return Err(McpError::Http(format!(
                "token request refused ({})",
                res.status()
            )));
        }
        let t: Value = res.json().await?;
        let base = Saved {
            client_id: self.client_id.clone(),
            token_endpoint: self.token_endpoint.clone(),
            resource: self.resource.clone(),
            access_token: String::new(),
            refresh_token: None,
            expires_at: 0,
        };
        self.store.save(&self.name, &apply_token(&base, &t)?)
    }

    async fn wait_for_code(&self) -> Result<String, McpError> {
        loop {
            let (mut sock, _) = self
                .listener
                .accept()
                .await
                .map_err(|e| McpError::Http(e.to_string()))?;
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let target = head.split_whitespace().nth(1).unwrap_or("/");
            let Ok(u) = url::Url::parse(&format!("http://127.0.0.1{target}")) else {
                continue;
            };
            if u.path() != "/callback" {
                let _ = sock
                    .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n")
                    .await;
                continue;
            }
            let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
            let ok = q.get("state") == Some(&self.state) && q.contains_key("code");
            let body = if ok {
                "Signed in to Anvil. You can close this tab."
            } else {
                "Sign-in failed. Go back to Anvil and try again."
            };
            let _ = sock
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
            if let Some(err) = q.get("error") {
                return Err(McpError::Protocol(format!("sign-in refused: {err}")));
            }
            if ok {
                return Ok(q["code"].clone());
            }
        }
    }
}
