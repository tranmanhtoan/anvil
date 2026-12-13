//! Helpers shared by the Phase 2 daemon tests (state-level, no HTTP).

use std::path::Path;
use std::process::Command;

use anvil_protocol::{AutonomyTier, Session};

use crate::AppState;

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
            AutonomyTier::Low,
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
