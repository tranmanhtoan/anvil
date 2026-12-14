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
                out.push(p.strip_prefix(base).unwrap().to_string_lossy().into_owned());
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
