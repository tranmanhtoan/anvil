use anvil_protocol::{
    AdaptersResponse, AutonomyTier, CreateProjectRequest, CreateSessionRequest, ForkSessionRequest,
    ForkSessionResponse, HealthResponse, PreflightReport, Project, RewindRequest, RewindResponse,
    SendTurnRequest, SendTurnResponse, Session, SessionEvent,
};
use clap::{Parser, Subcommand};

mod approvals;
mod device;
mod fleet;
mod knowledge;
mod level1;
mod pack;
mod spec;
mod team;

#[derive(Debug, Parser)]
#[command(name = "anvil", about = "Anvil CLI — Thin Client for anvild")]
struct Cli {
    /// Base URL of running anvild daemon (or set ANVIL_DAEMON_URL)
    #[arg(long)]
    daemon: Option<String>,
    /// Daemon bearer token (or set ANVIL_TOKEN). Defaults to reading <data-dir>/daemon.token.
    #[arg(long)]
    token: Option<String>,
    /// anvild data directory, used to find daemon.token and when auto-starting anvild
    /// (or set ANVIL_DATA_DIR). Defaults to the per-user app-data dir.
    #[arg(long)]
    data_dir: Option<std::path::PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Check daemon health and loaded adapter count
    Health,
    /// List registered *.adapter.toml engines
    Adapters,
    /// Scan installed engines, config files, tools and local LLM servers
    Doctor,
    /// Ask a coding agent to do something in this folder (works in a sandbox copy)
    Ask {
        /// What you want done, e.g. "fix the crash when the cart is empty"
        #[arg(required = true, num_args = 1..)]
        prompt: Vec<String>,
        /// Engine for a new session (default: the first ready one)
        #[arg(long)]
        engine: Option<String>,
        /// Start a fresh session instead of continuing the open one
        #[arg(long)]
        new: bool,
    },
    /// Copy the sandbox changes into this folder (left uncommitted)
    Apply,
    /// Undo the last step in the sandbox
    Rewind,
    /// Show or set your experience tier (1 = beginner … 4 = control plane)
    Tier {
        #[arg(value_parser = clap::value_parser!(u8).range(1..=4))]
        level: Option<u8>,
    },
    /// Work with `.kiro/specs/` task DAGs in this folder
    Spec {
        #[command(subcommand)]
        action: SpecCmd,
    },
    /// List actions an agent is waiting for you to approve
    Approvals,
    /// Allow a waiting action (id or its first characters, from `anvil approvals`)
    Approve { id: String },
    /// Refuse a waiting action
    Deny { id: String },
    /// Show and set the engine team: roles, health, failover
    Team(team::TeamArgs),
    /// Show this machine's model tier and set the local-model fallback chain
    Device(device::DeviceArgs),
    /// Index the project's knowledge and read its audit report
    Knowledge(knowledge::KnowledgeArgs),
    /// Share and install Brain Packs: signed bundles of steering, specs, skills and knowledge
    Pack(pack::PackArgs),
    /// Register remote anvild instances and check on them
    Fleet(fleet::FleetArgs),
    /// Create, list and revoke API tokens (for example a read-only token for a phone)
    Token(fleet::TokenArgs),
    /// Manage projects
    Project {
        #[command(subcommand)]
        action: ProjectCmd,
    },
    /// Manage multi-agent sessions
    Session {
        #[command(subcommand)]
        action: SessionCmd,
    },
}

#[derive(Debug, Subcommand)]
enum SpecCmd {
    /// Show every spec task, its wave and its state
    List,
    /// Run the ready tasks of a spec in parallel, one sandbox session each
    Run {
        /// Spec folder name under .kiro/specs/
        spec: String,
        /// Engine that runs the tasks (see `anvil adapters`)
        #[arg(long)]
        engine: String,
        /// Keep going wave after wave until the spec is finished or a task fails
        #[arg(long)]
        all: bool,
        #[arg(long, default_value = "medium")]
        autonomy: String,
    },
}
#[derive(Debug, Subcommand)]
enum ProjectCmd {
    Add {
        name: String,
        root_path: String,
        #[arg(long)]
        branch: Option<String>,
    },
    List,
}

#[derive(Debug, Subcommand)]
enum SessionCmd {
    New {
        #[arg(long)]
        project: String,
        #[arg(long, default_value = "mock")]
        engine: String,
        #[arg(long, default_value = "low")]
        autonomy: String,
        #[arg(long)]
        budget: Option<f64>,
    },
    List {
        #[arg(long)]
        project: Option<String>,
    },
    Send {
        session_id: String,
        prompt: String,
    },
    Events {
        session_id: String,
    },
    Rewind {
        session_id: String,
        target_sha: String,
    },
    Fork {
        session_id: String,
        #[arg(long)]
        engine: String,
        #[arg(long)]
        goal: String,
        #[arg(long)]
        from_sha: Option<String>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let data_dir = cli
        .data_dir
        .clone()
        .or_else(|| std::env::var_os("ANVIL_DATA_DIR").map(std::path::PathBuf::from))
        .unwrap_or_else(anvil_protocol::default_data_dir);
    let daemon_url = cli
        .daemon
        .clone()
        .or_else(|| std::env::var("ANVIL_DAEMON_URL").ok())
        .unwrap_or_else(|| "http://127.0.0.1:7700".to_string());
    let base = daemon_url.trim_end_matches('/').to_string();
    // Before reading the token: a freshly started daemon creates it.
    level1::ensure_daemon(&base, &data_dir).await?;
    let token = cli
        .token
        .clone()
        .or_else(|| std::env::var("ANVIL_TOKEN").ok())
        .or_else(|| std::fs::read_to_string(data_dir.join("daemon.token")).ok())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(t) = &token {
        headers.insert(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {t}").parse()?,
        );
    }
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()?;
    let result = run(cli, &client, &base, &data_dir).await;
    if let Err(e) = &result {
        let unauthorized = e
            .downcast_ref::<reqwest::Error>()
            .and_then(reqwest::Error::status)
            == Some(reqwest::StatusCode::UNAUTHORIZED);
        if unauthorized {
            eprintln!(
                "hint: anvild rejected the token. Pass --token, set ANVIL_TOKEN, or point \
                 --data-dir at the daemon's data dir (looked in {}).",
                data_dir.display()
            );
        }
    }
    result
}

async fn run(
    cli: Cli,
    client: &reqwest::Client,
    base: &str,
    data_dir: &std::path::Path,
) -> anyhow::Result<()> {
    match cli.command {
        Commands::Ask {
            prompt,
            engine,
            new,
        } => level1::ask(client, base, prompt.join(" "), engine, new).await?,
        Commands::Approvals => approvals::list(client, base).await?,
        Commands::Approve { id } => approvals::decide(client, base, &id, true).await?,
        Commands::Deny { id } => approvals::decide(client, base, &id, false).await?,
        Commands::Apply => level1::apply(client, base).await?,
        Commands::Rewind => level1::rewind(client, base).await?,
        Commands::Tier { level } => level1::tier(client, base, level).await?,
        Commands::Spec { action } => spec::run(client, base, action).await?,
        Commands::Team(args) => team::run(client, base, args).await?,
        Commands::Device(args) => device::run(client, base, args).await?,
        Commands::Knowledge(args) => knowledge::run(client, base, args).await?,
        Commands::Pack(args) => pack::run(client, base, data_dir, args).await?,
        Commands::Fleet(args) => {
            fleet::run_fleet(client, base, args, &mut std::io::stdin().lock()).await?
        }
        Commands::Token(args) => fleet::run_token(client, base, args).await?,
        Commands::Health => {
            let h: HealthResponse = client
                .get(format!("{base}/v1/health"))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            println!("{}", serde_json::to_string_pretty(&h)?);
        }
        Commands::Adapters => {
            let res: AdaptersResponse = client
                .get(format!("{base}/v1/adapters"))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            for a in res.adapters {
                println!("{:<14} | {:<14?} | {}", a.id, a.transport, a.display_name);
            }
        }
        Commands::Doctor => {
            let root = std::env::current_dir()?.to_string_lossy().into_owned();
            let r: PreflightReport = client
                .get(format!("{base}/v1/preflight"))
                .query(&[("wait", "true"), ("root", root.as_str())])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            println!("Engines (scanned in {} ms):", r.elapsed_ms);
            for e in &r.engines {
                let status = serde_json::to_value(e.status)?;
                println!(
                    "  {:<12} {:<15} {}",
                    e.id,
                    status.as_str().unwrap_or("?"),
                    e.detail
                );
                for c in &e.config_files {
                    println!("  {:<12} {:<15} config: {c}", "", "");
                }
            }
            println!("Tools:");
            for t in &r.tools {
                println!(
                    "  {:<12} {}",
                    t.name,
                    t.path.as_deref().unwrap_or("not found")
                );
            }
            println!("Local LLM servers:");
            for l in &r.local_llms {
                let state = if l.reachable {
                    l.models.join(", ")
                } else {
                    "not running".into()
                };
                println!("  {:<12} {:<24} {state}", l.name, l.base_url);
            }
        }
        Commands::Project { action } => match action {
            ProjectCmd::Add {
                name,
                root_path,
                branch,
            } => {
                let p: Project = client
                    .post(format!("{base}/v1/projects"))
                    .json(&CreateProjectRequest {
                        name,
                        root_path,
                        default_branch: branch,
                    })
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                println!("{}", serde_json::to_string_pretty(&p)?);
            }
            ProjectCmd::List => {
                let list: Vec<Project> = client
                    .get(format!("{base}/v1/projects"))
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                println!("{}", serde_json::to_string_pretty(&list)?);
            }
        },
        Commands::Session { action } => match action {
            SessionCmd::New {
                project,
                engine,
                autonomy,
                budget,
            } => {
                let tier = AutonomyTier::parse(&autonomy)
                    .ok_or_else(|| anyhow::anyhow!("invalid autonomy tier: {autonomy}"))?;
                let s: Session = client
                    .post(format!("{base}/v1/sessions"))
                    .json(&CreateSessionRequest {
                        project_id: project,
                        engine_id: engine,
                        autonomy_tier: tier,
                        budget_limit_usd: budget,
                        route_prompt: None,
                        route_has_image: None,
                    })
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                println!("{}", serde_json::to_string_pretty(&s)?);
            }
            SessionCmd::List { project } => {
                let url = match project {
                    Some(pid) => format!("{base}/v1/sessions?project_id={pid}"),
                    None => format!("{base}/v1/sessions"),
                };
                let list: Vec<Session> = client
                    .get(url)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                println!("{}", serde_json::to_string_pretty(&list)?);
            }
            SessionCmd::Send { session_id, prompt } => {
                let res: SendTurnResponse = client
                    .post(format!("{base}/v1/sessions/{session_id}/turn"))
                    .json(&SendTurnRequest {
                        prompt,
                        has_image: None,
                        new_wave: None,
                        cascade: None,
                    })
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
            SessionCmd::Events { session_id } => {
                let list: Vec<SessionEvent> = client
                    .get(format!("{base}/v1/sessions/{session_id}/events"))
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                println!("{}", serde_json::to_string_pretty(&list)?);
            }
            SessionCmd::Rewind {
                session_id,
                target_sha,
            } => {
                let res: RewindResponse = client
                    .post(format!("{base}/v1/sessions/{session_id}/rewind"))
                    .json(&RewindRequest { target_sha })
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
            SessionCmd::Fork {
                session_id,
                engine,
                goal,
                from_sha,
            } => {
                let res: ForkSessionResponse = client
                    .post(format!("{base}/v1/sessions/{session_id}/fork"))
                    .json(&ForkSessionRequest {
                        target_engine_id: engine,
                        from_sha,
                        goal,
                        dead_ends: Vec::new(),
                    })
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?;
                println!("{}", serde_json::to_string_pretty(&res)?);
            }
        },
    }
    Ok(())
}
