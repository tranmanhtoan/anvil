use std::path::Path;
use std::process::Command;

use anvil_protocol::{ApplyPackResponse, TokenScope};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::packs::tests::{Side, side};
use crate::test_support::{client_with, make_token};

fn git_state(repo: &Path) -> (Vec<u8>, Vec<u8>) {
    let head = Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap()
        .stdout;
    (head, std::fs::read(repo.join(".git/index")).unwrap())
}

fn files_under(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let relative = p.strip_prefix(base).unwrap().to_str().unwrap();
                out.push(relative.replace(std::path::MAIN_SEPARATOR, "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Pack `demo` (steering, spec, skill, AGENTS.md) installed on a second daemon.
async fn installed() -> Side {
    let a = side().await;
    let b = side().await;
    let key = a.keygen().await;
    a.write_repo("AGENTS.md", "# pack rules\n");
    a.write_repo(".kiro/steering/style.md", "pack style\n");
    a.write_repo(".kiro/specs/feat/tasks.md", "# T\n- [ ] `1.1` One\n");
    a.write_skill("lint");
    let bytes = a
        .export_ok(&["agents", "steering", "specs", "skills"])
        .await;
    assert_eq!(
        b.import(bytes, Some(&key.fingerprint)).await.status(),
        StatusCode::CREATED
    );
    b
}

async fn apply(b: &Side, force: bool) -> reqwest::Response {
    b.http
        .post(b.url("/v1/packs/demo/1.0.0/apply"))
        .json(&json!({"project_id": b.project, "force": force}))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn import_alone_never_writes_into_a_repo() {
    let b = installed().await;
    assert_eq!(files_under(b.fx.repo.path()), ["app.rs"]);
}

#[tokio::test]
async fn apply_writes_the_mapped_files_and_runs_no_git() {
    let b = installed().await;
    let git = git_state(b.fx.repo.path());
    let r = apply(&b, false).await;
    assert_eq!(r.status(), StatusCode::OK);
    let done: ApplyPackResponse = r.json().await.unwrap();
    assert_eq!(done.written.len(), 4);
    assert_eq!(
        files_under(b.fx.repo.path()),
        [
            ".kiro/skills/lint/SKILL.md",
            ".kiro/specs/feat/tasks.md",
            ".kiro/steering/style.md",
            "AGENTS.md",
            "app.rs"
        ]
    );
    assert_eq!(git, git_state(b.fx.repo.path()));
    let report = anvil_spec::scan(b.fx.repo.path());
    assert!(report.issues.is_empty());
}

#[tokio::test]
async fn a_differing_file_gives_409_with_the_list_and_force_overwrites() {
    let b = installed().await;
    b.write_repo("AGENTS.md", "mine\n");
    b.write_repo(".kiro/steering/style.md", "mine too\n");
    let before = files_under(b.fx.repo.path());
    let r = apply(&b, false).await;
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["error"], "files differ");
    assert_eq!(
        body["differing"],
        json!([".kiro/steering/style.md", "AGENTS.md"])
    );
    assert_eq!(files_under(b.fx.repo.path()), before);
    assert_eq!(
        std::fs::read_to_string(b.fx.repo.path().join("AGENTS.md")).unwrap(),
        "mine\n"
    );
    assert_eq!(apply(&b, true).await.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(b.fx.repo.path().join("AGENTS.md")).unwrap(),
        "# pack rules\n"
    );
}

#[tokio::test]
async fn apply_checks_its_inputs_and_the_viewer_gate() {
    let b = installed().await;
    let r = b
        .http
        .post(b.url("/v1/packs/demo/1.0.0/apply"))
        .json(&json!({"project_id": "nope"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let r = b
        .http
        .post(b.url("/v1/packs/other/1.0.0/apply"))
        .json(&json!({"project_id": b.project}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let viewer = client_with(&make_token(&b.fx.state, TokenScope::Viewer));
    let r = viewer
        .post(b.url("/v1/packs/demo/1.0.0/apply"))
        .json(&json!({"project_id": b.project}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}

const ADAPTER: &str = "schema_version = 1\nid = \"tool-x\"\ndisplay_name = \"Tool X\"\ntransport = \"ndjson_stdio\"\n[binary]\ncommand = \"tool-x\"\nargs = [\"--serve\"]\n";

async fn with_adapter(id_in_file: &str) -> Side {
    let a = side().await;
    let b = side().await;
    let key = a.keygen().await;
    a.write_repo(
        "adapters/x.adapter.toml",
        &ADAPTER.replace("tool-x", id_in_file),
    );
    let bytes = a.export_ok(&["adapters"]).await;
    assert_eq!(
        b.import(bytes, Some(&key.fingerprint)).await.status(),
        StatusCode::CREATED
    );
    b
}

async fn enable(b: &Side, id: &str, confirm: bool) -> reqwest::Response {
    b.http
        .post(b.url(&format!("/v1/packs/demo/1.0.0/adapters/{id}/enable")))
        .json(&json!({ "confirm": confirm }))
        .send()
        .await
        .unwrap()
}

async fn adapter_ids(b: &Side) -> Vec<String> {
    let v: Value = b
        .http
        .get(b.url("/v1/adapters"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn pack_adapters_are_inactive_until_confirmed_and_load_after_a_restart() {
    let b = with_adapter("tool-x").await;
    assert!(!adapter_ids(&b).await.contains(&"tool-x".to_string()));
    let list: Vec<anvil_protocol::PackInfo> = b
        .http
        .get(b.url("/v1/packs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list[0].adapters, ["tool-x"]);

    let r: anvil_protocol::EnableAdapterResponse =
        enable(&b, "tool-x", false).await.json().await.unwrap();
    assert!(!r.enabled);
    assert_eq!(r.command, "tool-x --serve");
    assert!(!b.fx.state.data_dir.join("user-adapters").exists());

    let r: anvil_protocol::EnableAdapterResponse =
        enable(&b, "tool-x", true).await.json().await.unwrap();
    assert!(r.enabled && r.message.contains("restart"));
    assert!(!adapter_ids(&b).await.contains(&"tool-x".to_string()));
    assert_eq!(
        enable(&b, "tool-x", true).await.status(),
        StatusCode::CONFLICT
    );

    // A restart rebuilds the registry from the same data dir.
    let extra = tempfile::tempdir().unwrap();
    let again = crate::test_support::state_with(&b.fx.state.data_dir, extra.path());
    assert!(again.adapters.get("tool-x").is_some());
    // The registry reads user-adapters, never the packs directory.
    assert!(std::fs::read_dir(b.fx.state.data_dir.join("packs/demo/1.0.0/files/adapters")).is_ok());
    assert_eq!(
        again
            .adapters
            .list()
            .iter()
            .filter(|m| m.id == "tool-x")
            .count(),
        1
    );
}

#[tokio::test]
async fn enabling_a_built_in_id_or_an_unknown_id_fails() {
    let b = with_adapter("mock").await;
    assert_eq!(
        enable(&b, "mock", true).await.status(),
        StatusCode::CONFLICT
    );
    assert!(!b.fx.state.data_dir.join("user-adapters").exists());
    assert_eq!(
        enable(&b, "nope", true).await.status(),
        StatusCode::NOT_FOUND
    );
}
