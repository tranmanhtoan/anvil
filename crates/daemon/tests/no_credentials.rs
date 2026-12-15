//! AC 9: a failover run never copies credential values into the database, events, responses or logs.

use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use anvil_daemon::{AppState, build_router};
use anvil_protocol::{CreateProjectRequest, CreateSessionRequest, SendTurnRequest, Session};
use rusqlite::types::ValueRef;
use serde_json::{Value, json};
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl Write for LogCapture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogCapture {
    type Writer = LogCapture;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

fn manifest(dir: &Path, id: &str, vendor: &str) {
    let toml = format!(
        "schema_version = 1\nid = \"{id}\"\ndisplay_name = \"{id}\"\nvendor = \"{vendor}\"\ntransport = \"mock\"\n\n[auth]\nmode = \"native_cli_or_env\"\nenv_keys = [\"ANTHROPIC_API_KEY\", \"ANVIL_LOCAL_API_KEY\"]\n"
    );
    std::fs::write(dir.join(format!("{id}.adapter.toml")), toml).unwrap();
}

/// Every text-like value of every table, as `table.column = value` lines.
fn dump_database(db: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut lines = Vec::new();
    for table in tables {
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for (i, name) in names.iter().enumerate() {
                let text = match row.get_ref(i).unwrap() {
                    ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                    ValueRef::Blob(b) => String::from_utf8_lossy(b).into_owned(),
                    ValueRef::Integer(n) => n.to_string(),
                    ValueRef::Real(f) => f.to_string(),
                    ValueRef::Null => continue,
                };
                lines.push(format!("{table}.{name} = {text}"));
            }
        }
    }
    lines
}

#[tokio::test]
async fn a_failover_run_leaves_no_credential_marker_anywhere() {
    let marker_local = format!("anvil-marker-{}", uuid::Uuid::new_v4());
    let marker_cloud = format!("anvil-marker-{}", uuid::Uuid::new_v4());
    // SAFETY: this integration test binary has one test; nothing else reads the environment now.
    unsafe {
        std::env::set_var("ANVIL_LOCAL_API_KEY", &marker_local);
        std::env::set_var("ANTHROPIC_API_KEY", &marker_cloud);
    }
    let logs = LogCapture::default();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_env_filter("debug")
            .with_writer(logs.clone())
            .finish(),
    )
    .unwrap();

    let repo = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let adapters = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    git(repo.path(), &["config", "user.name", "t"]);
    git(repo.path(), &["config", "user.email", "t@example.com"]);
    std::fs::write(repo.path().join("app.rs"), "fn main() {}\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-m", "init"]);
    manifest(adapters.path(), "mock-a", "vendor-a");
    manifest(adapters.path(), "mock-b", "vendor-b");

    let state = AppState::new(data.path(), adapters.path()).unwrap();
    anvil_daemon::installed::refresh_installed(&state).await;
    let token = state.token.to_string();
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder()
        .default_headers(
            [(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            )]
            .into_iter()
            .collect(),
        )
        .build()
        .unwrap();

    let mut bodies = Vec::new();
    let res = http
        .post(format!("{base}/v1/projects"))
        .json(&CreateProjectRequest {
            name: "p".into(),
            root_path: repo.path().to_string_lossy().into(),
            default_branch: None,
        })
        .send()
        .await
        .unwrap();
    let project: anvil_protocol::Project = res.json().await.unwrap();
    for (engine, role) in [("mock-a", "lead"), ("mock-b", "deputy")] {
        let res = http
            .put(format!("{base}/v1/team/roster/{engine}"))
            .json(&json!({ "role": role }))
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success());
    }
    let session: Session = http
        .post(format!("{base}/v1/sessions"))
        .json(&CreateSessionRequest {
            project_id: project.id.clone(),
            engine_id: "mock-a".into(),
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
    let turn = http
        .post(format!("{base}/v1/sessions/{}/turn", session.id))
        .json(&SendTurnRequest {
            prompt: "fail[mock-a]:insufficient_quota".into(),
            has_image: None,
            new_wave: None,
            cascade: None,
        })
        .send()
        .await
        .unwrap();
    assert!(
        turn.status().is_success(),
        "failover turn: {}",
        turn.status()
    );
    let body: Value = turn.json().await.unwrap();
    assert_eq!(
        body["failover"]["to_engine"], "mock-b",
        "the scenario must really fail over"
    );
    bodies.push(body.to_string());
    for path in [
        "/v1/adapters",
        "/v1/team/engines",
        "/v1/team/failovers",
        "/v1/team/settings",
        "/v1/state",
    ] {
        bodies.push(
            http.get(format!("{base}{path}"))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
        );
    }

    let db = data.path().join("anvil.db");
    let dump = dump_database(&db);
    assert!(
        dump.iter()
            .any(|l| l.starts_with("failovers.to_engine = mock-b"))
    );
    let captured = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        !captured.is_empty(),
        "the log capture must have seen output"
    );
    for marker in [&marker_local, &marker_cloud] {
        assert!(
            !dump.iter().any(|l| l.contains(marker.as_str())),
            "marker in database"
        );
        assert!(
            !bodies.iter().any(|b| b.contains(marker.as_str())),
            "marker in a response"
        );
        assert!(!captured.contains(marker.as_str()), "marker in logs");
    }
}
