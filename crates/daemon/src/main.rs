use std::net::SocketAddr;
use std::path::PathBuf;

use anvil_daemon::{AppState, build_router};
use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "anvild", about = "Anvil Core Daemon — Zero-Telemetry Multi-Agent Runtime")]
struct Args {
    /// Loopback bind address
    #[arg(long, default_value = "127.0.0.1:7700")]
    bind: SocketAddr,

    /// Out-of-tree data directory (SQLite DB, worktree pool, Shadow-Git stores)
    #[arg(long, default_value = ".anvil-dev")]
    data_dir: PathBuf,

    /// Directory containing declarative *.adapter.toml manifests
    #[arg(long, default_value = "adapters")]
    adapters_dir: PathBuf,
    /// Extra browser origin allowed by CORS (repeatable), e.g. a UI dev server
    /// `http://localhost:5173`. Loopback on the bind port and Tauri are always allowed.
    #[arg(long = "cors-origin")]
    cors_origins: Vec<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let mut state = AppState::new(&args.data_dir, &args.adapters_dir)?;
    let mut origins = anvil_daemon::auth::default_origins(args.bind.port());
    origins.extend(args.cors_origins);
    state.cors_origins = std::sync::Arc::new(origins);
    let adapters_count = state.adapters.len();
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    tracing::info!(
        bind = %args.bind,
        data_dir = %args.data_dir.display(),
        token_file = %args.data_dir.join(anvil_daemon::auth::TOKEN_FILE).display(),
        adapters = adapters_count,
        telemetry = "disabled",
        "anvild ready"
    );
    axum::serve(listener, app).await?;
    Ok(())
}
