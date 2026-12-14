//! `anvil fleet` (remote anvild instances) and `anvil token` (API tokens of this daemon).
use std::io::Read;

use anvil_protocol::{
    CreateFleetInstanceRequest, CreateTokenRequest, CreateTokenResponse, FleetInstanceCreated,
    FleetInstancesResponse, FleetStatus, TokenScope, TokensResponse,
};
use anyhow::{Context, bail};
use clap::{Args, Subcommand};

use crate::level1::send_json;

/// Environment variable read by `anvil fleet add` when `--token-stdin` is not given.
pub const FLEET_TOKEN_ENV: &str = "ANVIL_FLEET_TOKEN";

#[derive(Debug, Args)]
pub struct FleetArgs {
    /// Print raw JSON instead of a table
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: FleetCmd,
}

#[derive(Debug, Subcommand)]
pub enum FleetCmd {
    /// Register a remote anvild. Its token is read from stdin (--token-stdin) or from
    /// ANVIL_FLEET_TOKEN, never from the command line.
    Add {
        name: String,
        /// https://host[:port] (http:// only for loopback or with --allow-plain-http)
        base_url: String,
        /// Read the remote token from the first line of stdin
        #[arg(long)]
        token_stdin: bool,
        /// PEM file of a CA (or self-signed certificate) to trust for this instance
        #[arg(long)]
        ca: Option<std::path::PathBuf>,
        /// Allow plain HTTP to a non-loopback host
        #[arg(long)]
        allow_plain_http: bool,
    },
    /// List registered instances
    List,
    /// Forget an instance and delete its stored token (by id or name)
    Remove { id: String },
    /// Reach an instance and show its health, resources and sessions (by id or name)
    Status { id: String },
}

#[derive(Debug, Args)]
pub struct TokenArgs {
    /// Print raw JSON instead of a table
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: TokenCmd,
}

#[derive(Debug, Subcommand)]
pub enum TokenCmd {
    /// Create a token; the secret is printed once and cannot be shown again
    Create {
        label: String,
        /// `viewer` is read-only (recommended for a phone); `admin` can approve and roll back
        #[arg(long, default_value = "viewer", value_parser = ["viewer", "admin"])]
        scope: String,
    },
    /// List tokens (never their secrets)
    List,
    /// Revoke a token
    Revoke { id: String },
}

/// The fleet token from stdin when asked, else from the environment.
pub fn read_fleet_token(
    from_stdin: bool,
    stdin: &mut dyn Read,
    env: Option<String>,
) -> anyhow::Result<String> {
    let raw = if from_stdin {
        let mut s = String::new();
        stdin
            .read_to_string(&mut s)
            .context("reading the token from stdin")?;
        s.lines().next().unwrap_or("").to_string()
    } else {
        env.unwrap_or_default()
    };
    let token = raw.trim().to_string();
    if token.is_empty() {
        bail!("no fleet token: pipe it with --token-stdin or set {FLEET_TOKEN_ENV}");
    }
    Ok(token)
}

/// Resolves `key` to an instance id, matching the id first and then the (unique) name.
pub fn resolve_instance(r: &FleetInstancesResponse, key: &str) -> anyhow::Result<String> {
    r.instances
        .iter()
        .find(|i| i.id == key)
        .or_else(|| r.instances.iter().find(|i| i.name == key))
        .map(|i| i.id.clone())
        .ok_or_else(|| {
            anyhow::anyhow!("no fleet instance with id or name '{key}'; see `anvil fleet list`")
        })
}

async fn resolve(client: &reqwest::Client, base: &str, key: &str) -> anyhow::Result<String> {
    let r: FleetInstancesResponse =
        send_json(client.get(format!("{base}/v1/fleet/instances"))).await?;
    resolve_instance(&r, key)
}

pub fn format_instances(r: &FleetInstancesResponse) -> String {
    if r.instances.is_empty() {
        return "No fleet instances. Add one with `anvil fleet add`.\n".into();
    }
    let mut out = format!("{:<38} {:<20} {}\n", "ID", "NAME", "URL");
    for i in &r.instances {
        out.push_str(&format!("{:<38} {:<20} {}\n", i.id, i.name, i.base_url));
    }
    out
}

pub fn format_status(s: &FleetStatus) -> String {
    if !s.reachable {
        return format!(
            "unreachable ({} ms): {}\n",
            s.latency_ms,
            s.error.as_deref().unwrap_or("unknown error")
        );
    }
    let mut out = format!(
        "reachable in {} ms, version {}\n",
        s.latency_ms,
        s.version.as_deref().unwrap_or("?")
    );
    if let Some(r) = &s.resources {
        out.push_str(&format!(
            "uptime {}s, device tier {}, {} running, {} waiting for approval\n",
            r.uptime_s, r.device_tier, r.running_sessions, r.pending_approvals
        ));
    }
    for sess in s.sessions.iter().flatten() {
        out.push_str(&format!(
            "  {} {:<14} {}\n",
            sess.id,
            sess.engine_id,
            sess.status.as_str()
        ));
    }
    out
}

pub fn format_tokens(r: &TokensResponse) -> String {
    if r.tokens.is_empty() {
        return "No API tokens.\n".into();
    }
    let mut out = format!("{:<38} {:<20} {:<7} {}\n", "ID", "LABEL", "SCOPE", "STATE");
    for t in &r.tokens {
        let state = if t.revoked_at.is_some() {
            "revoked"
        } else {
            "active"
        };
        out.push_str(&format!(
            "{:<38} {:<20} {:<7} {state}\n",
            t.id,
            t.label,
            t.scope.as_str()
        ));
    }
    out
}

fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

async fn delete(client: &reqwest::Client, url: String) -> anyhow::Result<()> {
    let res = client.delete(url).send().await?;
    if res.status().is_success() {
        return Ok(());
    }
    if res.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(res.error_for_status().unwrap_err().into());
    }
    let status = res.status();
    let body: serde_json::Value = res.json().await.unwrap_or_default();
    match body["error"].as_str() {
        Some(msg) => bail!("{msg}"),
        None => bail!("anvild returned {status}"),
    }
}

pub async fn run_fleet(
    client: &reqwest::Client,
    base: &str,
    args: FleetArgs,
    stdin: &mut dyn Read,
) -> anyhow::Result<()> {
    match args.action {
        FleetCmd::Add {
            name,
            base_url,
            token_stdin,
            ca,
            allow_plain_http,
        } => {
            let token = read_fleet_token(token_stdin, stdin, std::env::var(FLEET_TOKEN_ENV).ok())?;
            let ca_pem = match ca {
                Some(p) => Some(
                    std::fs::read_to_string(&p)
                        .with_context(|| format!("reading {}", p.display()))?,
                ),
                None => None,
            };
            let req = CreateFleetInstanceRequest {
                name,
                base_url,
                token,
                ca_pem,
                allow_plain_http,
            };
            let made: FleetInstanceCreated =
                send_json(client.post(format!("{base}/v1/fleet/instances")).json(&req)).await?;
            if args.json {
                return print_json(&made);
            }
            println!("added {} ({}) as {}", made.name, made.base_url, made.id);
        }
        FleetCmd::List => {
            let r: FleetInstancesResponse =
                send_json(client.get(format!("{base}/v1/fleet/instances"))).await?;
            if args.json {
                return print_json(&r);
            }
            print!("{}", format_instances(&r));
        }
        FleetCmd::Remove { id } => {
            let id = resolve(client, base, &id).await?;
            delete(client, format!("{base}/v1/fleet/instances/{id}")).await?;
            println!("removed {id}");
        }
        FleetCmd::Status { id } => {
            let id = resolve(client, base, &id).await?;
            let s: FleetStatus =
                send_json(client.get(format!("{base}/v1/fleet/instances/{id}/status"))).await?;
            if args.json {
                return print_json(&s);
            }
            print!("{}", format_status(&s));
        }
    }
    Ok(())
}

pub async fn run_token(
    client: &reqwest::Client,
    base: &str,
    args: TokenArgs,
) -> anyhow::Result<()> {
    match args.action {
        TokenCmd::Create { label, scope } => {
            let scope = TokenScope::parse(&scope).expect("clap checked the value");
            let made: CreateTokenResponse = send_json(
                client
                    .post(format!("{base}/v1/auth/tokens"))
                    .json(&CreateTokenRequest { label, scope }),
            )
            .await?;
            if args.json {
                return print_json(&made);
            }
            println!("{}", made.token);
            eprintln!(
                "{} token {} created. Copy the line above now; it is not shown again.",
                made.scope.as_str(),
                made.id
            );
        }
        TokenCmd::List => {
            let r: TokensResponse = send_json(client.get(format!("{base}/v1/auth/tokens"))).await?;
            if args.json {
                return print_json(&r);
            }
            print!("{}", format_tokens(&r));
        }
        TokenCmd::Revoke { id } => {
            delete(client, format!("{base}/v1/auth/tokens/{id}")).await?;
            println!("revoked {id}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
