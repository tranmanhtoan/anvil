//! Helpers shared by the Phase 2 daemon tests (state-level, no HTTP).

use std::path::Path;
use std::process::Command;

use anvil_protocol::{AutonomyTier, EngineHealth, SendTurnResponse, Session};

use crate::turn::{Hop, TurnError, execute_turn};
use crate::{ApiError, AppState};

pub(crate) fn init_git_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.name", "Anvil Test"]);
    run(&["config", "user.email", "test@anvil.local"]);
    std::fs::write(dir.join("app.rs"), "fn main() {}\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "init"]);
}

/// Writes `<id>.adapter.toml` for a mock-transport engine with the given vendor.
pub(crate) fn write_mock_manifest(dir: &Path, id: &str, vendor: &str) {
    let toml = format!(
        "schema_version = 1\nid = \"{id}\"\ndisplay_name = \"{id}\"\nvendor = \"{vendor}\"\ntransport = \"mock\"\n"
    );
    std::fs::write(dir.join(format!("{id}.adapter.toml")), toml).unwrap();
}

/// An `AppState` over `data` with the built-in manifests plus the manifests found in `extra`.
pub(crate) fn state_with(data: &Path, extra: &Path) -> AppState {
    AppState::new(data, extra).expect("app state")
}

/// Registers `repo` as a project and creates a session on `engine` with a fresh sandbox.
pub(crate) fn make_session(
    state: &AppState,
    repo: &Path,
    engine: &str,
    budget: Option<f64>,
) -> Session {
    make_session_with_tier(state, repo, engine, budget, AutonomyTier::Low)
}

pub(crate) fn make_session_with_tier(
    state: &AppState,
    repo: &Path,
    engine: &str,
    budget: Option<f64>,
    tier: AutonomyTier,
) -> Session {
    let root = repo.to_string_lossy().to_string();
    let existing = state
        .store
        .list_projects()
        .unwrap()
        .into_iter()
        .find(|p| p.root_path == root);
    let project =
        existing.unwrap_or_else(|| state.store.create_project("p", root, "main").unwrap());
    let lease = state.worktrees.allocate(repo, None).unwrap();
    let session = state
        .store
        .create_session(
            &project.id,
            None,
            engine,
            &lease.id,
            &lease.path.to_string_lossy(),
            tier,
            budget,
        )
        .unwrap();
    state
        .store
        .append_event(
            &session.id,
            anvil_protocol::EventKind::TurnComplete,
            serde_json::json!({ "phase": "worktree_initialized" }),
            Some(&lease.initial_sha),
        )
        .unwrap();
    session
}

/// Serves the router on a loopback port; returns the base URL and the bearer-authenticated and
/// anonymous clients.
pub(crate) async fn serve(state: &AppState) -> (String, reqwest::Client, reqwest::Client) {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", state.token).parse().unwrap(),
    );
    let authed = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let app = crate::build_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, authed, reqwest::Client::new())
}

/// A git repo, a data dir and mock engines `mock-a` (vendor `vendor-a`), `mock-b`, ... for turns.
pub(crate) struct Fixture {
    pub state: AppState,
    pub repo: tempfile::TempDir,
    pub _data: tempfile::TempDir,
    pub _extra: tempfile::TempDir,
}

impl Fixture {
    /// `engines` are `(id, vendor)` pairs written as mock-transport manifests.
    pub(crate) fn new(engines: &[(&str, &str)]) -> Self {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let extra = tempfile::tempdir().unwrap();
        init_git_repo(repo.path());
        for (id, vendor) in engines {
            write_mock_manifest(extra.path(), id, vendor);
        }
        let state = state_with(data.path(), extra.path());
        Self {
            state,
            repo,
            _data: data,
            _extra: extra,
        }
    }

    pub(crate) fn session(&self, engine: &str) -> Session {
        make_session(&self.state, self.repo.path(), engine, None)
    }

    /// Runs one turn and returns the full outcome.
    pub(crate) async fn run(
        &self,
        session: &Session,
        prompt: &str,
    ) -> Result<SendTurnResponse, TurnError> {
        let fresh = self.state.store.get_session(&session.id).unwrap();
        execute_turn(&self.state, fresh, prompt.into(), Hop::default()).await
    }

    pub(crate) async fn turn(&self, session: &Session, prompt: &str) -> Result<(), ApiError> {
        self.run(session, prompt)
            .await
            .map(|_| ())
            .map_err(|e| e.api)
    }

    pub(crate) fn health(&self, engine: &str) -> EngineHealth {
        self.state.store.get_health(engine).unwrap()
    }
}

/// A client that sends `Authorization: Bearer <token>`.
pub(crate) fn client_with(token: &str) -> reqwest::Client {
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

/// Creates an API token of `scope` directly in the store and returns its secret.
pub(crate) fn make_token(state: &AppState, scope: anvil_protocol::TokenScope) -> String {
    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    state
        .store
        .create_token("test", scope, &crate::auth::sha256_hex(&secret), 1)
        .unwrap();
    secret
}

/// Returns queued gate results (a passing one when the queue is empty) and records each call.
pub(crate) struct ScriptedGateRunner {
    pub unrunnable: std::sync::Mutex<Option<String>>,
    queue: std::sync::Mutex<std::collections::VecDeque<anvil_protocol::GateResult>>,
    /// `(worktree path, project id)` of every run.
    pub calls: std::sync::Mutex<Vec<(std::path::PathBuf, String)>>,
}

impl ScriptedGateRunner {
    pub(crate) fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            unrunnable: Default::default(),
            queue: Default::default(),
            calls: Default::default(),
        })
    }

    pub(crate) fn push(&self, r: anvil_protocol::GateResult) {
        self.queue.lock().unwrap().push_back(r);
    }

    pub(crate) fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

pub(crate) fn gate_result(
    outcome: anvil_protocol::GateOutcome,
    failed_step: Option<&str>,
) -> anvil_protocol::GateResult {
    anvil_protocol::GateResult {
        result: outcome,
        failed_step: failed_step.map(str::to_string),
        exit_code: failed_step.map(|_| 1),
        timed_out: false,
        duration_ms: 1,
        steps: vec![],
        trace: None,
        error: None,
    }
}

#[async_trait::async_trait]
impl crate::cascade::gate_runner::GateRunner for ScriptedGateRunner {
    fn runnable(&self) -> Result<(), String> {
        self.unrunnable.lock().unwrap().clone().map_or(Ok(()), Err)
    }

    async fn run(
        &self,
        job: &crate::cascade::gate_runner::GateJob<'_>,
        _cancel: &crate::cascade::cancel::Cancel,
    ) -> anvil_protocol::GateResult {
        self.calls
            .lock()
            .unwrap()
            .push((job.worktree.to_path_buf(), job.project_id.to_string()));
        self.queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| gate_result(anvil_protocol::GateOutcome::Passed, None))
    }
}
