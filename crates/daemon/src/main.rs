use std::net::SocketAddr;
use std::path::PathBuf;

use anvil_daemon::{AppState, build_router, net};
use clap::Parser;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

#[derive(Debug, Parser)]
#[command(
    name = "anvild",
    about = "Anvil Core Daemon — Zero-Telemetry Multi-Agent Runtime"
)]
struct Args {
    /// Loopback bind address
    #[arg(long, default_value = "127.0.0.1:7700")]
    bind: SocketAddr,

    /// Out-of-tree data directory (SQLite DB, worktree pool, Shadow-Git stores).
    /// Defaults to the per-user app-data dir (e.g. %LOCALAPPDATA%\anvil) or ANVIL_DATA_DIR.
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Extra *.adapter.toml manifests; same-id files override the built-ins.
    #[arg(long, default_value = "adapters")]
    adapters_dir: PathBuf,
    /// Extra browser origin allowed by CORS (repeatable), e.g. a UI dev server
    /// `http://localhost:5173`. Loopback on the bind port and Tauri are always allowed.
    #[arg(long = "cors-origin")]
    cors_origins: Vec<String>,
    /// PEM certificate chain; with `--tls-key` the daemon serves HTTPS.
    #[arg(long)]
    tls_cert: Option<PathBuf>,
    /// PEM private key for `--tls-cert`.
    #[arg(long)]
    tls_key: Option<PathBuf>,
    /// Allow a non-loopback `--bind` over plain HTTP (traffic and tokens are readable on the network).
    #[arg(long)]
    allow_insecure_remote: bool,
    /// URL engines use to reach this daemon's MCP gateway, when it differs from the bind address.
    #[arg(long)]
    public_url: Option<String>,
    /// Serve the built web UI (for example `apps/desktop/dist`) from this directory.
    #[arg(long)]
    ui_dir: Option<PathBuf>,
}

/// A configuration mistake: print it and exit 2 (clap's code for bad usage).
fn usage_error(msg: &str) -> ! {
    eprintln!("anvild: {msg}");
    std::process::exit(2)
}

fn main() -> anyhow::Result<()> {
    // Apps started from the Dock or Spotlight get a bare PATH; add the usual tool folders so
    // `kiro-cli`, `codex`, `claude`, `python3`... are found. Done before any thread exists.
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = anvil_protocol::augmented_path(std::env::var_os("PATH").as_deref(), home.as_deref());
    // SAFETY: nothing else is running yet: no runtime, no other threads.
    unsafe { std::env::set_var("PATH", path) };
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> anyhow::Result<()> {
    let args = Args::parse();
    if args.tls_cert.is_some() != args.tls_key.is_some() {
        usage_error("--tls-cert and --tls-key must be given together");
    }
    let scheme = net::bind_policy(
        args.bind,
        args.tls_cert.is_some(),
        args.allow_insecure_remote,
    )
    .unwrap_or_else(|e| usage_error(&e));
    let base_url = net::mcp_base_url(args.bind, scheme, args.public_url.as_deref())
        .unwrap_or_else(|e| usage_error(&e));
    let tls = match (&args.tls_cert, &args.tls_key) {
        (Some(c), Some(k)) => Some(net::load_tls(c, k).await.map_err(|e| {
            eprintln!("anvild: {e}");
            anyhow::anyhow!(e)
        })?),
        _ => None,
    };
    let logs = std::sync::Arc::new(anvil_daemon::logs::LogHub::default());
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer())
        .with(logs.layer())
        .init();
    let data_dir = args
        .data_dir
        .or_else(|| std::env::var_os("ANVIL_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(anvil_protocol::default_data_dir);
    let mut state = AppState::new(&data_dir, &args.adapters_dir)?;
    let mut origins = anvil_daemon::auth::default_origins(args.bind.port());
    origins.extend(args.cors_origins);
    state.cors_origins = std::sync::Arc::new(origins);
    state.mcp.set_base_url(base_url);
    state.logs = logs;
    state.trust_unknown_peer = false;
    state.ui_dir = args.ui_dir.map(std::sync::Arc::new);
    let adapters_count = state.adapters.len();
    state.spawn_background();
    let app = build_router(state).into_make_service_with_connect_info::<SocketAddr>();
    tracing::info!(
        bind = %args.bind,
        scheme = scheme.as_str(),
        data_dir = %data_dir.display(),
        token_file = %data_dir.join(anvil_daemon::auth::TOKEN_FILE).display(),
        adapters = adapters_count,
        telemetry = "disabled",
        "anvild ready"
    );
    match tls {
        Some(cfg) => axum_server::bind_rustls(args.bind, cfg).serve(app).await?,
        None => {
            let listener = tokio::net::TcpListener::bind(args.bind).await?;
            axum::serve(listener, app).await?;
        }
    }
    Ok(())
}
