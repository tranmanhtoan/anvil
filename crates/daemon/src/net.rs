//! Listener policy: TLS, the insecure-bind guard and the URL engines use to reach the MCP gateway.
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use axum_server::tls_rustls::RustlsConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

/// Plain HTTP on a non-loopback address needs an explicit opt-in.
pub fn bind_policy(addr: SocketAddr, tls: bool, allow_insecure: bool) -> Result<Scheme, String> {
    if tls {
        return Ok(Scheme::Https);
    }
    if addr.ip().to_canonical().is_loopback() || allow_insecure {
        return Ok(Scheme::Http);
    }
    Err(format!(
        "refusing to bind {addr} without TLS; pass --tls-cert/--tls-key or --allow-insecure-remote"
    ))
}

/// `--public-url` when given (validated), else `<scheme>://<host>:<port>` with an unspecified
/// bind IP replaced by `127.0.0.1`.
pub fn mcp_base_url(
    bind: SocketAddr,
    scheme: Scheme,
    public_url: Option<&str>,
) -> Result<String, String> {
    if let Some(raw) = public_url {
        let url = url::Url::parse(raw).map_err(|e| format!("invalid --public-url: {e}"))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err("invalid --public-url: expected http(s)://host[:port]".into());
        }
        return Ok(raw.trim_end_matches('/').to_string());
    }
    let ip = if bind.ip().is_unspecified() {
        IpAddr::from([127, 0, 0, 1])
    } else {
        bind.ip()
    };
    Ok(format!(
        "{}://{}",
        scheme.as_str(),
        SocketAddr::new(ip, bind.port())
    ))
}

/// Loads the PEM pair; the error names the file that failed.
pub async fn load_tls(cert: &Path, key: &Path) -> Result<RustlsConfig, String> {
    install_ring_provider();
    for (what, p) in [("certificate", cert), ("private key", key)] {
        std::fs::metadata(p).map_err(|e| format!("cannot read TLS {what} {}: {e}", p.display()))?;
    }
    RustlsConfig::from_pem_file(cert, key).await.map_err(|e| {
        format!(
            "invalid TLS PEM ({} / {}): {e}",
            cert.display(),
            key.display()
        )
    })
}

/// rustls panics without a process default when two providers are compiled in.
#[allow(deprecated)]
pub fn install_ring_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[cfg(test)]
mod tests;
