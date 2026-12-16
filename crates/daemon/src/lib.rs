use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anvil_adapters::{
    AcpAdapter, AdapterError, AdapterRegistry, CodexAdapter, EngineAdapter, MockReplayAdapter,
    NdjsonAdapter,
};
use anvil_broker::{Broker, BrokerError, HookBus, TurnRateLimiter};
use anvil_protocol::{
    AdaptersResponse, AgUiFrame, ApprovalStatus, ApprovalsResponse, CreateProjectRequest,
    CreateSessionRequest, EventKind, ForkSessionRequest, ForkSessionResponse, HealthResponse,
    ResolveApprovalRequest, RewindRequest, RewindResponse, SendTurnRequest, SendTurnResponse,
    StateSnapshotResponse,
};
use anvil_store::{Store, StoreError};
use anvil_worktree::{WorktreeError, WorktreeManager};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::{self, Stream, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
pub mod auth;
mod cascade;
mod device;
mod failover;
mod fleet;
mod fleet_proxy;
mod fork;
pub mod installed;
mod knowledge;
pub mod logs;
pub mod mcp;
pub mod net;
mod packs;
mod packs_export;
mod packs_repo;
mod packs_skills;
mod resources;
mod route;
mod specs;
mod team;
mod terminal;
#[cfg(test)]
mod test_support;
mod tokens;
mod turn;
mod ui;
mod ux;

#[cfg(test)]
pub(crate) type WaveHook = Arc<dyn Fn(&AppState) + Send + Sync>;

#[derive(Clone)]
pub struct AppState {
    /// Bearer token every non-health request must present (`<data_dir>/daemon.token`).
    pub token: Arc<str>,
    /// Browser origins allowed by CORS. Defaults to loopback on 7700 + Tauri.
    pub cors_origins: Arc<Vec<String>>,
    pub store: Store,
    pub worktrees: WorktreeManager,
    pub adapters: Arc<AdapterRegistry>,
    pub events_tx: broadcast::Sender<AgUiFrame>,
    pub broker: Arc<Broker>,
    /// `<project_id>:<spec_id>` of every spec whose wave is running right now.
    spec_runs: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Shell for the escape-hatch terminal (`ANVIL_TERMINAL_SHELL`); default: `$SHELL`.
    pub terminal_shell: Option<String>,
    /// MCP servers, their sign-in and the per-turn gateway endpoint.
    pub mcp: Arc<mcp::McpHub>,
    /// Engines whose binary was found; refreshed in the background (see `installed`).
    pub installed_cache: installed::InstalledCache,
    /// The daemon's data directory (holds `provenance.toml`).
    pub data_dir: Arc<PathBuf>,
    /// Device probe, model selection state and the model catalog (see `device`).
    pub device: Arc<anvil_local_harness::device::DeviceService>,
    pub catalog: Arc<anvil_local_harness::device::Catalog>,
    /// Built web UI served without a token (`--ui-dir`); `None` serves no static files.
    pub ui_dir: Option<Arc<PathBuf>>,
    /// Treat a request with no peer address as loopback for `/mcp/{key}`. True only for
    /// in-process test servers; `anvild` serves with connect info and leaves it false.
    pub trust_unknown_peer: bool,
    /// Ring buffer and live feed behind `GET /v1/logs/stream`.
    pub logs: Arc<logs::LogHub>,
    meter: Arc<resources::ResourceMeter>,
    /// Runs gate steps in the sandbox; tests replace it with a scripted runner.
    pub(crate) gate_runner: Arc<dyn cascade::gate_runner::GateRunner>,
    fleet_tokens: Arc<fleet::FleetTokens>,
    /// Test hook: replaces `LocalConfig::from_env()` for the `local` engine.
    #[cfg(test)]
    pub(crate) local_override: Arc<std::sync::Mutex<Option<anvil_local_harness::LocalConfig>>>,
    /// Test hook: runs after each round of a spec wave, before the next round's sessions.
    #[cfg(test)]
    pub(crate) wave_round_hook: Arc<std::sync::Mutex<Option<WaveHook>>>,
    /// Test hook: replaces the git-and-ledger provenance source of knowledge index runs.
    #[cfg(test)]
    pub(crate) source_override:
        Arc<std::sync::Mutex<Option<Arc<dyn anvil_context::provenance::ProvenanceSource>>>>,
}

impl AppState {
    pub fn new(data_dir: impl AsRef<Path>, adapters_dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        // Absolute: worktree/shadow-git paths are handed to `git` running in other directories.
        let data_dir = std::path::absolute(data_dir.as_ref())?;
        let data_dir = data_dir.as_path();
        std::fs::create_dir_all(data_dir)?;
        let token: Arc<str> = auth::load_or_create_token(data_dir)?.into();
        let store = Store::open(data_dir.join("anvil.db"))?;
        store.abandon_pending_approvals()?;
        store.recover_running_knowledge_runs()?;
        let worktrees = WorktreeManager::new(data_dir);
        let adapters = Arc::new(
            AdapterRegistry::load_with_builtins(adapters_dir.as_ref())?
                .with_user_dir(&data_dir.join("user-adapters")),
        );
        let (events_tx, _) = broadcast::channel(256);
        // ponytail: hooks load per project root once live adapters route tool calls (M2.3); empty for now.
        let broker = Arc::new(Broker::new(
            store.clone(),
            events_tx.clone(),
            HookBus::default(),
            TurnRateLimiter::per_minute(60),
        ));
        Ok(Self {
            token,
            cors_origins: Arc::new(auth::default_origins(7700)),
            store,
            worktrees,
            adapters,
            events_tx,
            broker,
            spec_runs: Arc::default(),
            mcp: Arc::new(mcp::McpHub::new(data_dir)),
            installed_cache: installed::InstalledCache::default(),
            data_dir: Arc::new(data_dir.to_path_buf()),
            device: Arc::new(anvil_local_harness::device::DeviceService::new(
                device::probe_from_env(),
            )),
            catalog: Arc::new(anvil_local_harness::device::Catalog::load(data_dir)),
            ui_dir: None,
            trust_unknown_peer: cfg!(test),
            logs: Arc::default(),
            meter: Arc::default(),
            gate_runner: Arc::new(cascade::gate_runner::ProcessGateRunner::new(data_dir)),
            fleet_tokens: Arc::new(fleet::FleetTokens::new(data_dir)),
            #[cfg(test)]
            local_override: Arc::default(),
            #[cfg(test)]
            wave_round_hook: Arc::default(),
            #[cfg(test)]
            source_override: Arc::default(),
            terminal_shell: std::env::var("ANVIL_TERMINAL_SHELL")
                .ok()
                .filter(|s| !s.is_empty()),
        })
    }

    fn emit(&self, frame: AgUiFrame) {
        let _ = self.events_tx.send(frame);
    }

    fn resolve_adapter(&self, engine_id: &str) -> Result<Box<dyn EngineAdapter>, ApiError> {
        self.build_adapter(engine_id, None)
    }
    /// `local_model` replaces the model of the `local` engine for this turn only.
    fn build_adapter(
        &self,
        engine_id: &str,
        local_model: Option<String>,
    ) -> Result<Box<dyn EngineAdapter>, ApiError> {
        self.build_adapter_with(engine_id, local_model, Vec::new())
    }

    /// Like `build_adapter`; `skills` reach only the `local` engine's system prompt.
    fn build_adapter_with(
        &self,
        engine_id: &str,
        local_model: Option<String>,
        skills: Vec<anvil_protocol::SkillSummary>,
    ) -> Result<Box<dyn EngineAdapter>, ApiError> {
        let manifest = self
            .adapters
            .get(engine_id)
            .ok_or_else(|| ApiError::BadRequest(format!("unknown engine '{engine_id}'")))?;
        match manifest.transport {
            anvil_protocol::TransportKind::Mock => {
                Ok(Box::new(MockReplayAdapter::new(manifest.id.clone())))
            }
            anvil_protocol::TransportKind::AcpStdio => Ok(Box::new(AcpAdapter::new(
                manifest.clone(),
                self.broker.clone(),
            ))),
            anvil_protocol::TransportKind::NativeRpc => Ok(Box::new(CodexAdapter::new(
                manifest.clone(),
                self.broker.clone(),
            ))),
            anvil_protocol::TransportKind::BuiltinLocal => {
                let mut cfg = self.local_config(local_model);
                cfg.pack_skills = skills;
                Ok(Box::new(anvil_local_harness::LocalAdapter::new(
                    self.broker.clone(),
                    cfg,
                )))
            }
            anvil_protocol::TransportKind::NdjsonStdio => {
                Ok(Box::new(NdjsonAdapter::new(manifest.clone())))
            }
            other => Err(ApiError::from(AdapterError::NotYetImplemented(
                manifest.id.clone(),
                other,
            ))),
        }
    }
}

#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    NotFound(String),
    NotImplemented(String),
    BudgetExceeded(String),
    TooManyRequests(String),
    Conflict(String),
    Forbidden(String),
    TooLarge(String),
    Internal(String),
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound(m) => Self::NotFound(m),
            StoreError::Conflict(m) => Self::Conflict(m),
            StoreError::Invalid(m) => Self::BadRequest(m),
            e @ StoreError::NeedsReindex => Self::Conflict(e.to_string()),
            other => Self::Internal(other.to_string()),
        }
    }
}

impl From<WorktreeError> for ApiError {
    fn from(err: WorktreeError) -> Self {
        match err {
            WorktreeError::NotAGitRepo(p) => Self::BadRequest(format!(
                "{} is not a git repository. Pick a folder that contains a .git directory, or run `git init` there first",
                p.display()
            )),
            e @ WorktreeError::DirtyRoot(_) => Self::Conflict(e.to_string()),
            other => Self::Internal(other.to_string()),
        }
    }
}

impl From<AdapterError> for ApiError {
    fn from(err: AdapterError) -> Self {
        match err {
            AdapterError::UnknownEngine(e) => Self::BadRequest(format!("unknown engine '{e}'")),
            AdapterError::NotYetImplemented(id, t) => Self::NotImplemented(format!(
                "engine '{id}' cannot run sessions yet: Anvil has no runner for its {t:?} transport \
                 (Rovo Dev's server mode does not publish its event format). \
                 Pick another engine, for example kiro, codex, claude-code, antigravity or local"
            )),
            AdapterError::Execution(m) => Self::BadRequest(m),
            other => Self::Internal(other.to_string()),
        }
    }
}

impl ApiError {
    pub fn message(&self) -> &str {
        match self {
            Self::BadRequest(m)
            | Self::NotFound(m)
            | Self::NotImplemented(m)
            | Self::BudgetExceeded(m)
            | Self::TooManyRequests(m)
            | Self::Conflict(m)
            | Self::Forbidden(m)
            | Self::TooLarge(m)
            | Self::Internal(m) => m,
        }
    }
}

impl ApiError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::NotImplemented(_) => StatusCode::NOT_IMPLEMENTED,
            Self::BudgetExceeded(_) => StatusCode::PAYMENT_REQUIRED,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::TooManyRequests(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        (status, Json(json!({ "error": self.message() }))).into_response()
    }
}

pub fn build_router(state: AppState) -> Router {
    let app = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/adapters", get(list_adapters))
        .route("/v1/adapters/health", get(adapters_health))
        .route("/v1/preflight", get(preflight))
        .route("/v1/state", get(state_snapshot))
        .route("/v1/stream", get(ag_ui_stream))
        .route("/v1/approvals", get(list_approvals))
        .route("/v1/approvals/{id}/resolve", post(resolve_approval))
        .route("/v1/projects", post(create_project).get(list_projects))
        .route("/v1/projects/open", post(ux::open_project))
        .route(
            "/v1/projects/{id}",
            axum::routing::patch(ux::update_project).delete(ux::delete_project),
        )
        .route("/v1/sessions", post(create_session).get(list_sessions))
        .route("/v1/sessions/{id}/events", get(list_session_events))
        .route("/v1/sessions/{id}/turn", post(send_turn))
        .route(
            "/v1/sessions/{id}/gate",
            post(cascade::gate_routes::run_session_gate),
        )
        .route(
            "/v1/cascade/settings",
            get(cascade::settings::get).put(cascade::settings::put),
        )
        .route(
            "/v1/projects/{id}/gate",
            get(cascade::gate_routes::get)
                .put(cascade::gate_routes::put)
                .delete(cascade::gate_routes::delete),
        )
        .route(
            "/v1/projects/{id}/gate/baseline",
            post(cascade::gate_routes::run_baseline),
        )
        .route("/v1/sessions/{id}/rewind", post(rewind_session))
        .route("/v1/sessions/{id}/fork", post(fork_session))
        .route("/v1/sessions/{id}/apply", post(ux::apply_session))
        .route("/v1/sessions/{id}/diff", get(ux::session_diff))
        .route("/v1/sessions/{id}/disk", get(ux::session_disk))
        .route("/v1/sessions/{id}/discard", post(ux::discard_session))
        .route("/v1/sessions/{id}/terminal", get(terminal::terminal))
        .route(
            "/v1/settings",
            get(ux::get_settings).post(ux::update_settings),
        )
        .route("/v1/specs", get(specs::list_specs))
        .route("/v1/specs/scan", post(specs::scan_specs))
        .route("/v1/specs/{id}/run-wave", post(specs::run_wave))
        .route("/v1/ask", post(ux::ask))
        .route("/v1/current", get(ux::current))
        .route(
            "/v1/projects/{id}/knowledge/index",
            post(knowledge::start_index),
        )
        .route("/v1/projects/{id}/knowledge/audit", get(knowledge::audit))
        .route("/v1/projects/{id}/knowledge/runs", get(knowledge::runs))
        .route("/v1/projects/{id}/knowledge/search", get(knowledge::search))
        .route("/v1/device", get(device::get_device))
        .route("/v1/device/chain", axum::routing::put(device::put_chain))
        .route("/v1/team/engines", get(team::list_engines))
        .route(
            "/v1/team/roster/{engine}",
            axum::routing::put(team::put_roster).delete(team::delete_roster),
        )
        .route(
            "/v1/team/engines/{engine}/reset-health",
            post(team::reset_health),
        )
        .route("/v1/team/failovers", get(team::list_failovers))
        .route(
            "/v1/team/settings",
            get(team::get_settings).put(team::put_settings),
        )
        .route("/v1/route/suggest", post(route::route_suggest))
        .route("/v1/team/stats", axum::routing::delete(route::delete_stats))
        .route("/v1/auth/whoami", get(tokens::whoami))
        .route("/v1/auth/tokens", post(tokens::create).get(tokens::list))
        .route(
            "/v1/auth/tokens/{id}",
            axum::routing::delete(tokens::revoke),
        )
        .route("/v1/resources", get(resources::get_resources))
        .route("/v1/logs/stream", get(logs::stream_logs))
        .route(
            "/v1/fleet/instances",
            post(fleet::create_instance).get(fleet::list_instances),
        )
        .route(
            "/v1/fleet/instances/{id}",
            axum::routing::delete(fleet::delete_instance),
        )
        .route("/v1/fleet/instances/{id}/status", get(fleet::status))
        .route(
            "/v1/fleet/{id}/proxy/{*path}",
            axum::routing::any(fleet_proxy::proxy),
        )
        .route("/v1/packs", get(packs::list))
        .route("/v1/packs/export", post(packs_export::export))
        .route(
            "/v1/packs/import",
            post(packs::import).layer(axum::extract::DefaultBodyLimit::max(
                anvil_spec::pack::install::MAX_BODY_BYTES,
            )),
        )
        .route(
            "/v1/packs/inspect",
            post(packs::inspect).layer(axum::extract::DefaultBodyLimit::max(
                anvil_spec::pack::install::MAX_BODY_BYTES,
            )),
        )
        .route("/v1/packs/keygen", post(packs::keygen))
        .route(
            "/v1/packs/trust",
            get(packs::list_trust).post(packs::add_trust),
        )
        .route(
            "/v1/packs/trust/{fingerprint}",
            axum::routing::delete(packs::remove_trust),
        )
        .route(
            "/v1/packs/{name}/{version}",
            axum::routing::delete(packs::delete),
        )
        .route(
            "/v1/packs/{name}/{version}/knowledge/search",
            get(packs::knowledge_search),
        )
        .route("/v1/packs/{name}/{version}/apply", post(packs_repo::apply))
        .route(
            "/v1/packs/{name}/{version}/adapters/{id}/enable",
            post(packs_repo::enable_adapter),
        )
        .route(
            "/v1/packs/{name}/{version}/skills/{skill}",
            axum::routing::put(packs_skills::toggle),
        )
        .route("/v1/mcp", get(mcp::overview))
        .route("/v1/mcp/servers", post(mcp::add_server))
        .route(
            "/v1/mcp/servers/{name}",
            axum::routing::delete(mcp::remove_server),
        )
        .route("/v1/mcp/servers/{name}/login", post(mcp::login))
        .route("/v1/mcp/servers/{name}/logout", post(mcp::logout))
        .route("/v1/mcp/always-allowed/remove", post(mcp::forget))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::require_token,
        ))
        // Engines reach the gateway with the per-turn key in the path, not the daemon token.
        .route("/mcp/{key}", post(mcp::endpoint).get(mcp::endpoint_get))
        // MCP clients probe for OAuth metadata; the gateway has none (the key is the credential).
        .route(
            "/.well-known/{*rest}",
            get(|| async { StatusCode::NOT_FOUND }),
        );
    // The UI fallback is attached after the token layer, so `GET /` needs no token and gets
    // no `MatchedPath`. Without `--ui-dir` the router is unchanged from Phase 1.
    let app = if state.ui_dir.is_some() {
        app.fallback(ui::serve)
    } else {
        app
    };
    // Outermost, so CORS preflights are answered before the token check.
    app.layer(auth::cors_layer(&state.cors_origins))
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        telemetry: "disabled".to_string(),
        adapters_loaded: state.adapters.len(),
    })
}

async fn list_adapters(State(state): State<AppState>) -> Json<AdaptersResponse> {
    Json(AdaptersResponse {
        adapters: state.adapters.list(),
    })
}

async fn adapters_health(
    State(state): State<AppState>,
) -> Json<anvil_protocol::AdaptersHealthResponse> {
    Json(anvil_protocol::AdaptersHealthResponse {
        adapters: anvil_adapters::check_health(state.adapters.list()).await,
    })
}
#[derive(Deserialize)]
struct PreflightQuery {
    /// Wait for phase 2 (healthchecks) instead of returning phase 1 and streaming phase 2.
    #[serde(default)]
    wait: bool,
    /// Project root for project-level config checks (`./CLAUDE.md`, `./.kiro/...`).
    root: Option<String>,
}

async fn preflight(
    State(state): State<AppState>,
    Query(q): Query<PreflightQuery>,
) -> Json<anvil_protocol::PreflightReport> {
    use anvil_adapters::probe::{ScanEnv, scan_phase1, scan_phase2};
    let manifests = state.adapters.list();
    let env = ScanEnv::from_os(q.root.map(PathBuf::from));
    let phase1 = scan_phase1(&manifests, &env).await;
    if q.wait {
        return Json(scan_phase2(&manifests, phase1).await);
    }
    let report = phase1.clone();
    let tx = state.events_tx.clone();
    tokio::spawn(async move {
        let report = scan_phase2(&manifests, report).await;
        let _ = tx.send(AgUiFrame::PreflightUpdated { report });
    });
    Json(phase1)
}

async fn state_snapshot(
    State(state): State<AppState>,
) -> Result<Json<StateSnapshotResponse>, ApiError> {
    Ok(Json(StateSnapshotResponse {
        projects: state.store.list_projects()?,
        sessions: state.store.list_sessions(None)?,
    }))
}

async fn ag_ui_stream(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let initial = AgUiFrame::StateSnapshot {
        projects: state.store.list_projects().unwrap_or_default(),
        sessions: state.store.list_sessions(None).unwrap_or_default(),
    };
    let rx = state.events_tx.subscribe();
    let initial_stream = stream::once(async move { frame_to_sse(initial) });
    let live_stream = BroadcastStream::new(rx).filter_map(|item| async move {
        match item {
            Ok(frame) => Some(frame_to_sse(frame)),
            Err(_) => None,
        }
    });
    Sse::new(initial_stream.chain(live_stream)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("heartbeat"),
    )
}

fn frame_to_sse(frame: AgUiFrame) -> Result<SseEvent, Infallible> {
    let data = serde_json::to_string(&frame).unwrap_or_else(|_| "{}".to_string());
    Ok(SseEvent::default().data(data))
}

#[derive(Deserialize)]
struct ApprovalsQuery {
    status: Option<String>,
}

async fn list_approvals(
    State(state): State<AppState>,
    Query(q): Query<ApprovalsQuery>,
) -> Result<Json<ApprovalsResponse>, ApiError> {
    let status = match q.status.as_deref() {
        None | Some("") => None,
        Some(s) => Some(
            ApprovalStatus::parse(s)
                .ok_or_else(|| ApiError::BadRequest(format!("unknown approval status '{s}'")))?,
        ),
    };
    Ok(Json(ApprovalsResponse {
        approvals: state.store.list_approvals(status)?,
    }))
}

async fn resolve_approval(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ResolveApprovalRequest>,
) -> Result<Json<anvil_protocol::Approval>, ApiError> {
    if req.remember && req.approve {
        // Check before resolving, so a refused "remember" leaves the approval pending.
        let pending = state
            .store
            .list_approvals(Some(anvil_protocol::ApprovalStatus::Pending))?
            .into_iter()
            .find(|a| a.id == id);
        if let Some(a) = pending {
            mcp::remember(&state.store, &a)?;
        }
    }
    match state.broker.resolve(&id, req.approve, req.note.as_deref()) {
        Ok(a) => Ok(Json(a)),
        Err(BrokerError::Store(e)) => Err(e.into()),
        Err(e @ BrokerError::AlreadyResolved(_)) => Err(ApiError::Conflict(e.to_string())),
        Err(e) => Err(ApiError::Internal(e.to_string())),
    }
}
async fn create_project(
    State(state): State<AppState>,
    Json(req): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<anvil_protocol::Project>), ApiError> {
    let root = PathBuf::from(&req.root_path);
    if !root.exists() {
        return Err(ApiError::BadRequest(format!(
            "the project folder {} does not exist. Check the path for typos",
            req.root_path
        )));
    }
    let branch = req.default_branch.unwrap_or_else(|| "main".to_string());
    let project = state
        .store
        .create_project(req.name, req.root_path, branch)?;
    Ok((StatusCode::CREATED, Json(project)))
}

async fn list_projects(
    State(state): State<AppState>,
) -> Result<Json<Vec<anvil_protocol::Project>>, ApiError> {
    Ok(Json(state.store.list_projects()?))
}

#[derive(Debug, Deserialize)]
struct SessionQuery {
    project_id: Option<String>,
}

async fn list_sessions(
    State(state): State<AppState>,
    Query(q): Query<SessionQuery>,
) -> Result<Json<Vec<anvil_protocol::Session>>, ApiError> {
    Ok(Json(state.store.list_sessions(q.project_id.as_deref())?))
}

async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Result<(StatusCode, Json<anvil_protocol::Session>), ApiError> {
    create_session_with(&state, req, None).await
}

/// Creates a session. `skills` is the wave's skill snapshot for a spec-wave task; `None` takes
/// the live set of enabled pack skills. Either way the session keeps that snapshot for good.
pub(crate) async fn create_session_with(
    state: &AppState,
    req: CreateSessionRequest,
    skills: Option<&[anvil_protocol::SkillSummary]>,
) -> Result<(StatusCode, Json<anvil_protocol::Session>), ApiError> {
    // `auto` is resolved first; any other id (even an unknown one) is used untouched.
    let mut req = req;
    if req.engine_id == "auto" {
        req.engine_id = route::resolve_auto(
            state,
            req.route_prompt.as_deref(),
            req.route_has_image.unwrap_or(false),
        )?;
    }
    if state.adapters.get(&req.engine_id).is_none() {
        return Err(ApiError::BadRequest(format!(
            "unknown engine '{}'",
            req.engine_id
        )));
    }
    // Refuse before creating a sandbox for an engine that cannot run.
    state.resolve_adapter(&req.engine_id)?;
    let project = state.store.get_project(&req.project_id)?;
    let lease = state
        .worktrees
        .allocate(Path::new(&project.root_path), None)?;
    let session = state.store.create_session(
        &project.id,
        None,
        &req.engine_id,
        &lease.id,
        &lease.path.to_string_lossy(),
        req.autonomy_tier,
        req.budget_limit_usd,
    )?;
    match skills {
        Some(s) => packs_skills::save_session_skills(state, &session.id, s)?,
        None => {
            let live = packs_skills::live_skills(state);
            packs_skills::save_session_skills(state, &session.id, &live)?;
        }
    }
    let init_ev = state.store.append_event(
        &session.id,
        EventKind::TurnComplete,
        json!({ "phase": "worktree_initialized", "branch": lease.branch }),
        Some(&lease.initial_sha),
    )?;
    state.emit(AgUiFrame::SessionCreated {
        session: session.clone(),
    });
    state.emit(AgUiFrame::SessionEvent { event: init_ev });
    Ok((StatusCode::CREATED, Json(session)))
}

#[derive(Debug, Deserialize)]
struct EventQuery {
    #[serde(default)]
    after_seq: i64,
}

async fn list_session_events(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<EventQuery>,
) -> Result<Json<Vec<anvil_protocol::SessionEvent>>, ApiError> {
    let _ = state.store.get_session(&id)?;
    Ok(Json(state.store.list_events(&id, q.after_seq)?))
}

async fn send_turn(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SendTurnRequest>,
) -> Result<Json<SendTurnResponse>, turn::TurnError> {
    let session = state.store.get_session(&id).map_err(ApiError::from)?;
    let hop = turn::Hop {
        origin_session_id: session.id.clone(),
        has_image: req.has_image.unwrap_or(false),
        new_wave: req.new_wave.unwrap_or(false),
        ..Default::default()
    };
    turn::execute_turn(&state, session, req.prompt, hop)
        .await
        .map(Json)
}

async fn rewind_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RewindRequest>,
) -> Result<Json<RewindResponse>, ApiError> {
    let session = state.store.get_session(&id)?;
    let shadow = state
        .worktrees
        .open_shadow(&session.worktree_id, PathBuf::from(&session.worktree_path))?;
    let new_sha = shadow.restore(&req.target_sha)?;
    let ev = state.store.append_event(
        &session.id,
        EventKind::Rewind,
        json!({ "restored_sha": req.target_sha }),
        Some(&new_sha),
    )?;
    state.emit(AgUiFrame::SessionEvent { event: ev });
    Ok(Json(RewindResponse {
        session_id: session.id,
        restored_sha: req.target_sha,
        new_checkpoint_sha: new_sha,
    }))
}

async fn fork_session(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ForkSessionRequest>,
) -> Result<(StatusCode, Json<ForkSessionResponse>), ApiError> {
    if state.adapters.get(&req.target_engine_id).is_none() {
        return Err(ApiError::BadRequest(format!(
            "unknown target engine '{}'",
            req.target_engine_id
        )));
    }
    let source = state.store.get_session(&id)?;
    let forked = fork::fork_core(
        &state,
        &source,
        &req.target_engine_id,
        req.from_sha,
        req.goal,
        req.dead_ends,
        source.budget_limit_usd,
    )?;
    Ok((
        StatusCode::CREATED,
        Json(ForkSessionResponse {
            session: forked.session,
            handoff: forked.handoff,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn authed_client(token: &str) -> reqwest::Client {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn token_and_cors_guard_the_api() {
        let data = tempfile::tempdir().unwrap();
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let token = state.token.clone();
        assert_eq!(
            std::fs::read_to_string(data.path().join(auth::TOKEN_FILE)).unwrap(),
            &*token
        );
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let anon = reqwest::Client::new();

        // Health stays open so clients can detect the daemon.
        assert!(
            anon.get(format!("{base}/v1/health"))
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
        // Everything else needs the token.
        let r = anon
            .get(format!("{base}/v1/projects"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        let r = anon
            .get(format!("{base}/v1/projects"))
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        let r = anon
            .get(format!("{base}/v1/projects"))
            .bearer_auth(&*token)
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
        // `?token=` is accepted only on the SSE stream.
        let r = anon
            .get(format!("{base}/v1/projects?token={token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        let r = anon
            .get(format!("{base}/v1/stream?token={token}"))
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
        drop(r);

        // CORS: only allowlisted origins get Access-Control-Allow-Origin.
        let acao = |origin: &'static str| {
            let anon = anon.clone();
            let url = format!("{base}/v1/projects");
            let token = token.clone();
            async move {
                anon.get(url)
                    .bearer_auth(&*token)
                    .header("Origin", origin)
                    .send()
                    .await
                    .unwrap()
                    .headers()
                    .get("access-control-allow-origin")
                    .map(|v| v.to_str().unwrap().to_string())
            }
        };
        assert_eq!(
            acao("http://127.0.0.1:7700").await.as_deref(),
            Some("http://127.0.0.1:7700")
        );
        assert_eq!(acao("https://evil.example").await, None);
    }

    #[tokio::test]
    async fn ask_reuses_session_then_apply_lands_uncommitted_changes() {
        use anvil_protocol::{
            ApplySessionResponse, AskRequest, AskResponse, CurrentResponse, SettingsResponse,
            UpdateSettingsRequest,
        };
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let token = state.token.clone();
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = authed_client(&token);
        let root = repo.path().to_string_lossy().to_string();

        // Tier: default 1, invalid rejected, 2 => medium autonomy for new sessions.
        let s: SettingsResponse = client
            .get(format!("{base}/v1/settings"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(s.ux_tier.0, 1);
        let bad = client
            .post(format!("{base}/v1/settings"))
            .json(&UpdateSettingsRequest { ux_tier: 5 })
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        client
            .post(format!("{base}/v1/settings"))
            .json(&UpdateSettingsRequest { ux_tier: 2 })
            .send()
            .await
            .unwrap();

        let ask = |prompt: &str| AskRequest {
            root_path: root.clone(),
            prompt: prompt.into(),
            engine_id: Some("mock".into()),
            new_session: false,
        };
        let first: AskResponse = client
            .post(format!("{base}/v1/ask"))
            .json(&ask("write:feature.rs:pub fn a() {}\n"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(first.created_session);
        assert_eq!(
            first.session.autonomy_tier,
            anvil_protocol::AutonomyTier::Medium
        );
        let second: AskResponse = client
            .post(format!("{base}/v1/ask"))
            .json(&ask("write:src/b.rs:fn b() {}\n"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!second.created_session);
        assert_eq!(second.session.id, first.session.id);
        // Nothing reached the user's repo yet.
        assert!(!repo.path().join("feature.rs").exists());
        // The review diff shows the session's changes without touching the user's repo.
        let diff: anvil_protocol::SessionDiffResponse = client
            .get(format!("{base}/v1/sessions/{}/diff", first.session.id))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(diff.files, ["feature.rs", "src/b.rs"]);
        assert!(
            diff.diff.contains("+++ b/feature.rs") && diff.diff.contains("+pub fn a() {}"),
            "{}",
            diff.diff
        );
        assert!(!repo.path().join("feature.rs").exists());

        let disk: anvil_protocol::SessionDiskResponse = client
            .get(format!("{base}/v1/sessions/{}/disk", first.session.id))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(disk.worktree_bytes > 0 && disk.shadow_bytes > 0, "{disk:?}");
        let cur: CurrentResponse = client
            .get(format!("{base}/v1/current"))
            .query(&[("root", root.as_str())])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(cur.session.unwrap().id, first.session.id);

        let sid = first.session.id.clone();
        let applied: ApplySessionResponse = client
            .post(format!("{base}/v1/sessions/{sid}/apply"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(applied.applied);
        let mut files = applied.files.clone();
        files.sort();
        assert_eq!(files, ["feature.rs", "src/b.rs"]);
        // The mock adapter trims the prompt, so no trailing newline.
        assert_eq!(
            std::fs::read_to_string(repo.path().join("feature.rs")).unwrap(),
            "pub fn a() {}"
        );
        assert!(repo.path().join("src/b.rs").exists());
        assert!(!Path::new(&first.session.worktree_path).exists());

        // Applied sessions are closed.
        let again = client
            .post(format!("{base}/v1/sessions/{sid}/apply"))
            .send()
            .await
            .unwrap();
        assert_eq!(again.status(), StatusCode::CONFLICT);
        let turn = client
            .post(format!("{base}/v1/sessions/{sid}/turn"))
            .json(&SendTurnRequest {
                prompt: "hi".into(),
                has_image: None,
                new_wave: None,
                cascade: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(turn.status(), StatusCode::CONFLICT);
        let cur: CurrentResponse = client
            .get(format!("{base}/v1/current"))
            .query(&[("root", root.as_str())])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(cur.session.is_none() && cur.project.is_some());

        // Not a git repo.
        let plain = tempfile::tempdir().unwrap();
        let r = client
            .post(format!("{base}/v1/ask"))
            .json(&AskRequest {
                root_path: plain.path().to_string_lossy().into(),
                prompt: "x".into(),
                engine_id: Some("mock".into()),
                new_session: false,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    fn init_git_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .current_dir(dir)
                .args(args)
                .status()
                .expect("git");
            assert!(status.success(), "git {:?} failed", args);
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "Anvil Test"]);
        run(&["config", "user.email", "test@anvil.local"]);
        std::fs::write(dir.join("app.rs"), "fn main() {}\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
    }

    #[tokio::test]
    async fn end_to_end_mock_session_turn_rewind_and_cross_engine_fork() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());

        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let token = state.token.clone();
        let app = build_router(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let base = format!("http://{addr}");
        let client = authed_client(&token);

        // 1. Health & zero-telemetry verification
        let h: HealthResponse = client
            .get(format!("{base}/v1/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(h.status, "ok");
        assert_eq!(h.telemetry, "disabled");
        assert!(h.adapters_loaded >= 6);
        let health: anvil_protocol::AdaptersHealthResponse = client
            .get(format!("{base}/v1/adapters/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let mock = health.adapters.iter().find(|a| a.id == "mock").unwrap();
        assert!(mock.ok && mock.installed);
        assert_eq!(health.adapters.len(), h.adapters_loaded);
        let pf: anvil_protocol::PreflightReport = client
            .get(format!("{base}/v1/preflight?wait=true"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(pf.phase, 2);
        assert_eq!(pf.engines.len(), h.adapters_loaded);
        let mock = pf.engines.iter().find(|e| e.id == "mock").unwrap();
        assert_eq!(mock.status, anvil_protocol::EngineStatus::Builtin);
        let pf: anvil_protocol::PreflightReport = client
            .get(format!("{base}/v1/preflight"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(pf.phase, 1);

        // 2. Register project
        let proj: anvil_protocol::Project = client
            .post(format!("{base}/v1/projects"))
            .json(&CreateProjectRequest {
                name: "sample".into(),
                root_path: repo.path().to_string_lossy().to_string(),
                default_branch: Some("main".into()),
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        // 3. Create mock session
        let sess: anvil_protocol::Session = client
            .post(format!("{base}/v1/sessions"))
            .json(&CreateSessionRequest {
                project_id: proj.id.clone(),
                engine_id: "mock".into(),
                autonomy_tier: anvil_protocol::AutonomyTier::Low,
                budget_limit_usd: Some(5.0),
                route_prompt: None,
                route_has_image: None,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        let initial_events: Vec<anvil_protocol::SessionEvent> = client
            .get(format!("{base}/v1/sessions/{}/events", sess.id))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let init_sha = initial_events[0].shadow_sha.clone().unwrap();

        // 4. Execute mock turn writing a file
        let turn: SendTurnResponse = client
            .post(format!("{base}/v1/sessions/{}/turn", sess.id))
            .json(&SendTurnRequest {
                prompt: "write:feature.rs:pub fn answer() -> u32 { 42 }\n".into(),
                has_image: None,
                new_wave: None,
                cascade: None,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let t1_sha = turn.shadow_sha.clone().unwrap();
        assert!(Path::new(&sess.worktree_path).join("feature.rs").exists());

        // 5. Fork onto Kiro engine from turn 1 checkpoint with dead_ends preserved
        let fork_resp = client
            .post(format!("{base}/v1/sessions/{}/fork", sess.id))
            .json(&ForkSessionRequest {
                target_engine_id: "kiro".into(),
                from_sha: Some(t1_sha.clone()),
                goal: "Add EARS tests for feature.rs".into(),
                dead_ends: vec!["avoid legacy auth helper".into()],
            })
            .send()
            .await
            .unwrap();
        let fork_status = fork_resp.status();
        let fork_body = fork_resp.text().await.unwrap();
        assert!(
            fork_status.is_success(),
            "fork failed ({fork_status}): {fork_body}"
        );
        let forked: ForkSessionResponse = serde_json::from_str(&fork_body).unwrap();
        assert_eq!(forked.session.engine_id, "kiro");
        assert_eq!(
            forked.session.parent_session_id.as_deref(),
            Some(sess.id.as_str())
        );
        assert!(forked.handoff.files.contains(&"feature.rs".to_string()));
        assert!(
            Path::new(&forked.session.worktree_path)
                .join("feature.rs")
                .exists()
        );

        // 6. Rewind original mock session back to init_sha
        let rewound: RewindResponse = client
            .post(format!("{base}/v1/sessions/{}/rewind", sess.id))
            .json(&RewindRequest {
                target_sha: init_sha.clone(),
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rewound.restored_sha, init_sha);
        assert!(!Path::new(&sess.worktree_path).join("feature.rs").exists());
        // Forked worktree still intact!
        assert!(
            Path::new(&forked.session.worktree_path)
                .join("feature.rs")
                .exists()
        );
    }

    #[tokio::test]
    async fn approval_inbox_http_resolves_suspended_tool_call() {
        use anvil_broker::{ToolCategory, ToolRequest, Verdict};
        let data = tempfile::tempdir().unwrap();
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let p = state.store.create_project("p", "/tmp/p", "main").unwrap();
        let s = state
            .store
            .create_session(
                &p.id,
                None,
                "mock",
                "wt",
                "/tmp/wt",
                anvil_protocol::AutonomyTier::Low,
                None,
            )
            .unwrap();
        let broker = state.broker.clone();
        let token = state.token.clone();
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let req = ToolRequest {
            session_id: s.id,
            tier: anvil_protocol::AutonomyTier::Low,
            tool_name: "run_command".into(),
            category: ToolCategory::ShellBuild,
            subject: "cargo build".into(),
            cwd: PathBuf::from("."),
            hook_depth: 0,
        };
        let task = tokio::spawn(async move { broker.authorize(&req).await.unwrap() });
        let client = authed_client(&token);
        let pending = loop {
            let r: ApprovalsResponse = client
                .get(format!("{base}/v1/approvals?status=pending"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if let Some(a) = r.approvals.into_iter().next() {
                break a;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(pending.subject, "cargo build");
        let url = format!("{base}/v1/approvals/{}/resolve", pending.id);
        let ok = client
            .post(&url)
            .json(&ResolveApprovalRequest {
                approve: true,
                note: None,
                remember: false,
            })
            .send()
            .await
            .unwrap();
        assert!(ok.status().is_success());
        assert!(matches!(task.await.unwrap(), Verdict::Allowed { .. }));
        let again = client
            .post(&url)
            .json(&ResolveApprovalRequest {
                approve: false,
                note: None,
                remember: false,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(again.status(), StatusCode::CONFLICT);
        let missing = client
            .post(format!("{base}/v1/approvals/nope/resolve"))
            .json(&ResolveApprovalRequest {
                approve: true,
                note: None,
                remember: false,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn spec_diamond_runs_in_waves_with_dependency_order() {
        use anvil_protocol::{RunWaveRequest, SpecProjectRef, SpecWaveState, SpecsResponse};
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        let tasks = "# Diamond\n- [ ] `1` write:a.txt:A\n- [ ] `2` write:b.txt:B\n- [ ] `3` write:c.txt:C depends_on: [1, 2]\n";
        for feature in ["stepwise", "auto"] {
            let dir = repo.path().join(".kiro/specs").join(feature);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("tasks.md"), tasks).unwrap();
        }
        for args in [vec!["add", "."], vec!["commit", "-m", "specs"]] {
            assert!(
                Command::new("git")
                    .current_dir(repo.path())
                    .args(&args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let store = state.store.clone();
        let token = state.token.clone();
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = authed_client(&token);
        let project = SpecProjectRef {
            project_id: None,
            root_path: Some(repo.path().to_string_lossy().into()),
        };

        let scanned: SpecsResponse = client
            .post(format!("{base}/v1/specs/scan"))
            .json(&project)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(scanned.issues.is_empty());
        let spec = scanned.specs.iter().find(|s| s.id == "stepwise").unwrap();
        assert_eq!(spec.wave_count, 2);
        let waves: Vec<_> = spec
            .tasks
            .iter()
            .map(|t| (t.key.as_str(), t.wave, t.state))
            .collect();
        assert_eq!(
            waves,
            [
                ("1", 0, SpecWaveState::Pending),
                ("2", 0, SpecWaveState::Pending),
                ("3", 1, SpecWaveState::Pending)
            ]
        );
        let run = |id: &str, all: bool| {
            let req = RunWaveRequest {
                project: SpecProjectRef {
                    project_id: Some(scanned.project_id.clone()),
                    root_path: None,
                },
                engine_id: "mock".into(),
                autonomy_tier: anvil_protocol::AutonomyTier::Medium,
                all,
            };
            let url = format!("{base}/v1/specs/{id}/run-wave");
            let client = client.clone();
            async move { client.post(url).json(&req).send().await.unwrap() }
        };

        // Wave 1: the two independent tasks run in separate sessions; the dependent one waits.
        let first: anvil_protocol::RunWaveResponse =
            run("stepwise", false).await.json().await.unwrap();
        let keys: Vec<_> = first.runs.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["1", "2"]);
        assert!(
            first
                .runs
                .iter()
                .all(|r| r.round == 1 && r.state == SpecWaveState::Done && r.error.is_none())
        );
        assert_ne!(first.runs[0].session_id, first.runs[1].session_id);
        assert_eq!(first.remaining, 1);
        let listed: SpecsResponse = client
            .get(format!("{base}/v1/specs"))
            .query(&[("project_id", scanned.project_id.as_str())])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let state_of = |k: &str| {
            listed
                .specs
                .iter()
                .find(|s| s.id == "stepwise")
                .unwrap()
                .tasks
                .iter()
                .find(|t| t.key == k)
                .unwrap()
                .state
        };
        assert_eq!(
            (state_of("1"), state_of("2"), state_of("3")),
            (
                SpecWaveState::Done,
                SpecWaveState::Done,
                SpecWaveState::Pending
            )
        );

        // Wave 2 starts only after both upstream tasks finished.
        let second: anvil_protocol::RunWaveResponse =
            run("stepwise", false).await.json().await.unwrap();
        assert_eq!(second.runs.len(), 1);
        assert_eq!(second.runs[0].key, "3");
        assert_eq!(second.remaining, 0);
        let upstream_done = first.runs.iter().map(|r| r.finished_at).max().unwrap();
        assert!(second.runs[0].started_at >= upstream_done);
        let again: anvil_protocol::RunWaveResponse =
            run("stepwise", false).await.json().await.unwrap();
        assert!(again.runs.is_empty());

        // `all` walks both waves in one call.
        let auto: anvil_protocol::RunWaveResponse = run("auto", true).await.json().await.unwrap();
        let rounds: Vec<_> = auto
            .runs
            .iter()
            .map(|r| (r.key.as_str(), r.round))
            .collect();
        assert_eq!(rounds, [("1", 1), ("2", 1), ("3", 2)]);
        assert_eq!(auto.remaining, 0);

        // Persisted rows: every task has a session and the diamond's dependencies.
        let rows = store.list_spec_waves(&scanned.project_id).unwrap();
        assert_eq!(rows.len(), 6);
        assert!(rows.iter().all(|r| r.state == SpecWaveState::Done
            && r.session_id.is_some()
            && r.assigned_engine.as_deref() == Some("mock")));
        let third = rows
            .iter()
            .find(|r| r.spec_path.ends_with("auto") && r.task_key == "3")
            .unwrap();
        assert_eq!(third.depends_on, vec!["1", "2"]);
        // The task's file landed only in its own worktree, never in the user's repo.
        let sessions = store.list_sessions(Some(&scanned.project_id)).unwrap();
        assert_eq!(sessions.len(), 6);
        assert!(
            sessions
                .iter()
                .any(|s| Path::new(&s.worktree_path).join("a.txt").exists())
        );
        assert!(!repo.path().join("a.txt").exists());

        // Unknown spec and unknown engine.
        let missing = run("nope", false).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminal_socket_runs_a_shell_in_the_worktree_and_checks_token_and_origin() {
        use futures_util::SinkExt;
        use tokio_tungstenite::connect_async;
        use tokio_tungstenite::tungstenite::{
            Error as WsError, Message as WsMessage, client::IntoClientRequest,
        };

        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let mut state = AppState::new(data.path(), &adapters_dir).expect("app state");
        state.terminal_shell = Some("/bin/sh".into());
        let token = state.token.clone();
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = format!("http://{addr}");
        let client = authed_client(&token);
        let project: anvil_protocol::Project = client
            .post(format!("{base}/v1/projects"))
            .json(&CreateProjectRequest {
                name: "t".into(),
                root_path: repo.path().to_string_lossy().into(),
                default_branch: None,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let session: anvil_protocol::Session = client
            .post(format!("{base}/v1/sessions"))
            .json(&CreateSessionRequest {
                project_id: project.id,
                engine_id: "mock".into(),
                autonomy_tier: anvil_protocol::AutonomyTier::Low,
                budget_limit_usd: None,
                route_prompt: None,
                route_has_image: None,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let worktree_name = Path::new(&session.worktree_path)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let url = format!("ws://{addr}/v1/sessions/{}/terminal", session.id);

        // No token, wrong token: rejected before the upgrade.
        for bad in [url.clone(), format!("{url}?token=nope")] {
            match connect_async(bad).await {
                Err(WsError::Http(res)) => assert_eq!(res.status(), 401),
                other => panic!("expected 401, got {other:?}"),
            }
        }
        // A browser page from another origin is refused even with the token.
        let mut req = format!("{url}?token={token}")
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("origin", "http://evil.example".parse().unwrap());
        match connect_async(req).await {
            Err(WsError::Http(res)) => assert_eq!(res.status(), 403),
            other => panic!("expected 403, got {other:?}"),
        }

        let (mut ws, _) = connect_async(format!("{url}?token={token}"))
            .await
            .expect("connect");
        ws.send(WsMessage::Text(
            r#"{"type":"resize","cols":100,"rows":30}"#.into(),
        ))
        .await
        .unwrap();
        ws.send(WsMessage::Binary(
            b"echo anvil-pty-$((20+22)); pwd; stty size\n"
                .to_vec()
                .into(),
        ))
        .await
        .unwrap();
        let mut seen = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !(seen.contains("anvil-pty-42")
            && seen.contains(&worktree_name)
            && seen.contains("30 100"))
        {
            let next = tokio::time::timeout_at(deadline, ws.next())
                .await
                .unwrap_or_else(|_| panic!("timed out; saw {seen:?}"));
            match next {
                Some(Ok(WsMessage::Binary(b))) => seen.push_str(&String::from_utf8_lossy(&b)),
                Some(Ok(_)) => {}
                other => panic!("socket ended early: {other:?}; saw {seen:?}"),
            }
        }
        // Exiting the shell closes the socket.
        ws.send(WsMessage::Binary(b"exit\n".to_vec().into()))
            .await
            .unwrap();
        let end = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(Ok(m)) = ws.next().await {
                if m.is_close() {
                    return;
                }
            }
        })
        .await;
        assert!(end.is_ok(), "socket stayed open after the shell exited");
    }

    #[tokio::test]
    async fn open_project_registers_the_git_toplevel_once() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        std::fs::create_dir_all(repo.path().join("src/deep")).unwrap();
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let token = state.token.clone();
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = authed_client(&token);
        let open = |p: String| {
            let (c, url) = (client.clone(), format!("{base}/v1/projects/open"));
            async move {
                c.post(url)
                    .json(&serde_json::json!({ "root_path": p }))
                    .send()
                    .await
                    .unwrap()
            }
        };

        let first: anvil_protocol::Project = open(repo.path().to_string_lossy().into())
            .await
            .json()
            .await
            .unwrap();
        let again: anvil_protocol::Project =
            open(repo.path().join("src/deep").to_string_lossy().into())
                .await
                .json()
                .await
                .unwrap();
        assert_eq!(
            first.id, again.id,
            "a subfolder resolves to the same project"
        );
        assert!(
            again
                .root_path
                .ends_with(repo.path().file_name().unwrap().to_str().unwrap())
        );

        assert_eq!(
            open("/definitely/not/here".into()).await.status(),
            StatusCode::BAD_REQUEST
        );
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(
            open(plain.path().to_string_lossy().into()).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(open("  ".into()).await.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn an_engine_without_a_runner_is_refused_before_a_sandbox_is_made() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let token = state.token.clone();
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = authed_client(&token);
        let project: anvil_protocol::Project = client
            .post(format!("{base}/v1/projects/open"))
            .json(&json!({ "root_path": repo.path().to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let res = client
            .post(format!("{base}/v1/sessions"))
            .json(&json!({ "project_id": project.id, "engine_id": "rovo", "autonomy_tier": "low" }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_IMPLEMENTED);
        let body = res.text().await.unwrap();
        assert!(body.contains("Pick another engine"), "{body}");
        let sessions: Vec<anvil_protocol::Session> = client
            .get(format!("{base}/v1/sessions"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(sessions.is_empty(), "no session was created");
    }

    #[tokio::test]
    async fn discard_removes_the_sandbox_and_leaves_the_project_alone() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let token = state.token.clone();
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = authed_client(&token);
        let root = repo.path().to_string_lossy().to_string();

        let ask: anvil_protocol::AskResponse = client
            .post(format!("{base}/v1/ask"))
            .json(&anvil_protocol::AskRequest {
                root_path: root.clone(),
                prompt: "write:scratch.txt:throwaway\n".into(),
                engine_id: Some("mock".into()),
                new_session: false,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let wt = Path::new(&ask.session.worktree_path).to_path_buf();
        assert!(wt.join("scratch.txt").exists());

        let res = client
            .post(format!("{base}/v1/sessions/{}/discard", ask.session.id))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
        assert!(!wt.exists(), "the sandbox copy is gone");
        assert!(
            !repo.path().join("scratch.txt").exists(),
            "nothing reached the project"
        );
        let after: Vec<anvil_protocol::Session> = client
            .get(format!("{base}/v1/sessions"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            after
                .iter()
                .find(|s| s.id == ask.session.id)
                .unwrap()
                .status,
            anvil_protocol::SessionStatus::Done
        );
        // A closed session takes no more turns, discards or applies.
        for path in ["discard", "apply"] {
            let again = client
                .post(format!("{base}/v1/sessions/{}/{path}", ask.session.id))
                .send()
                .await
                .unwrap();
            assert_eq!(again.status(), StatusCode::CONFLICT, "{path}");
        }
        let turn = client
            .post(format!("{base}/v1/sessions/{}/turn", ask.session.id))
            .json(&serde_json::json!({ "prompt": "hi" }))
            .send()
            .await
            .unwrap();
        assert_eq!(turn.status(), StatusCode::CONFLICT);
        let unknown = client
            .post(format!("{base}/v1/sessions/nope/discard"))
            .send()
            .await
            .unwrap();
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn projects_can_be_renamed_and_removed_without_touching_the_folder() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let token = state.token.clone();
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = authed_client(&token);
        let ask: anvil_protocol::AskResponse = client
            .post(format!("{base}/v1/ask"))
            .json(&anvil_protocol::AskRequest {
                root_path: repo.path().to_string_lossy().to_string(),
                prompt: "write:scratch.txt:x\n".into(),
                engine_id: Some("mock".into()),
                new_session: false,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let pid = ask.session.project_id.clone();
        let url = format!("{base}/v1/projects/{pid}");
        let blank = client
            .patch(&url)
            .json(&serde_json::json!({ "name": "  " }))
            .send()
            .await
            .unwrap();
        assert_eq!(blank.status(), StatusCode::BAD_REQUEST);
        let renamed: anvil_protocol::Project = client
            .patch(&url)
            .json(&serde_json::json!({ "name": "My app" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(renamed.name, "My app");
        let moved = tempfile::tempdir().unwrap();
        init_git_repo(moved.path());
        let plain = tempfile::tempdir().unwrap();
        for bad in [
            plain.path().to_string_lossy().to_string(),
            "/no/such/folder".into(),
        ] {
            let r = client
                .patch(&url)
                .json(&serde_json::json!({ "root_path": bad }))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{bad}");
        }
        let repointed: anvil_protocol::Project = client
            .patch(&url)
            .json(&serde_json::json!({ "root_path": moved.path() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            std::fs::canonicalize(&repointed.root_path).unwrap(),
            std::fs::canonicalize(moved.path()).unwrap()
        );
        assert_eq!(repointed.name, "My app");
        let wt = Path::new(&ask.session.worktree_path).to_path_buf();
        assert_eq!(
            client.delete(&url).send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert!(!wt.exists(), "the sandbox copy is gone");
        assert!(repo.path().join(".git").exists(), "the folder is untouched");
        let left: Vec<anvil_protocol::Project> = client
            .get(format!("{base}/v1/projects"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(left.is_empty());
        assert_eq!(
            client.delete(&url).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn the_app_origin_may_rename_and_remove_projects() {
        let data = tempfile::tempdir().unwrap();
        let adapters_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
        let state = AppState::new(data.path(), &adapters_dir).expect("app state");
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for method in ["PATCH", "DELETE"] {
            let res = reqwest::Client::new()
                .request(reqwest::Method::OPTIONS, format!("{base}/v1/projects/x"))
                .header("origin", "tauri://localhost")
                .header("access-control-request-method", method)
                .header(
                    "access-control-request-headers",
                    "authorization,content-type",
                )
                .send()
                .await
                .unwrap();
            let allowed = res
                .headers()
                .get("access-control-allow-methods")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            assert!(allowed.contains(method), "{method} not allowed: {allowed}");
        }
    }
}
