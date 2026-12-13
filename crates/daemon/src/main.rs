use std::net::SocketAddr;
use std::path::PathBuf;

use anvil_daemon::{AppState, build_router};
use clap::Parser;
use tracing_subscriber::EnvFilter;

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
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let data_dir = args
        .data_dir
        .or_else(|| std::env::var_os("ANVIL_DATA_DIR").map(PathBuf::from))
        .unwrap_or_else(anvil_protocol::default_data_dir);
    let mut state = AppState::new(&data_dir, &args.adapters_dir)?;
    let mut origins = anvil_daemon::auth::default_origins(args.bind.port());
    origins.extend(args.cors_origins);
    state.cors_origins = std::sync::Arc::new(origins);
    state.mcp.set_base_url(format!("http://{}", args.bind));
    let adapters_count = state.adapters.len();
    state.spawn_background();
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    tracing::info!(
        bind = %args.bind,
        data_dir = %data_dir.display(),
        token_file = %data_dir.join(anvil_daemon::auth::TOKEN_FILE).display(),
        adapters = adapters_count,
        telemetry = "disabled",
        "anvild ready"
    );
    axum::serve(listener, app).await?;
    Ok(())
}
