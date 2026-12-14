use anvil_protocol::{
    AuditCounts, Basis, ChunkOutcome, ChunkRecord, InspectResponse, InstallResponse,
    KeygenResponse, PackInfo, Provenance, SearchHit, TokenScope, TrustedKeyInfo,
};
use anvil_spec::pack::{Limits, read_archive};
use anvil_store::RunSummary;
use reqwest::StatusCode;
use serde_json::json;

use crate::test_support::{Fixture, client_with, make_token, serve};

pub(super) fn skill_md(name: &str) -> String {
    format!("---\nname: {name}\ndescription: Does {name}\n---\nBody of {name}\n")
}

pub(super) struct Side {
    pub fx: Fixture,
    pub base: String,
    pub http: reqwest::Client,
    pub project: String,
}

pub(super) async fn side() -> Side {
    let fx = Fixture::new(&[]);
    let (base, http, _) = serve(&fx.state).await;
    let project = fx
        .state
        .store
        .create_project("p", fx.repo.path().to_string_lossy(), "main")
        .unwrap()
        .id;
    Side {
        fx,
        base,
        http,
        project,
    }
}

impl Side {
    pub fn url(&self, p: &str) -> String {
        format!("{}{p}", self.base)
    }

    pub async fn keygen(&self) -> KeygenResponse {
        let r = self
            .http
            .post(self.url("/v1/packs/keygen"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
        r.json().await.unwrap()
    }

    pub fn write_repo(&self, rel: &str, text: &str) {
        let p = self.fx.repo.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    pub fn write_skill(&self, name: &str) {
        let dir = self.fx.state.data_dir.join("skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), skill_md(name)).unwrap();
    }

    pub async fn export(&self, body: serde_json::Value) -> reqwest::Response {
        self.http
            .post(self.url("/v1/packs/export"))
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    pub async fn export_ok(&self, include: &[&str]) -> Vec<u8> {
        let r = self
            .export(json!({"name":"demo","version":"1.0.0","description":"d","include":include,"project_id":self.project}))
            .await;
        assert_eq!(r.status(), StatusCode::OK, "{}", r.text().await.unwrap());
        r.bytes().await.unwrap().to_vec()
    }

    pub async fn import(&self, bytes: Vec<u8>, trust: Option<&str>) -> reqwest::Response {
        let mut url = self.url("/v1/packs/import");
        if let Some(t) = trust {
            url.push_str(&format!("?trust_fingerprint={t}"));
        }
        self.http.post(url).body(bytes).send().await.unwrap()
    }

    pub fn seed_run(&self, chunks: &[(&str, Provenance, ChunkOutcome, &str)]) {
        let store = &self.fx.state.store;
        let run = store
            .begin_knowledge_run(&self.project, &anvil_protocol::IndexParams::default())
            .unwrap();
        let records: Vec<ChunkRecord> = chunks
            .iter()
            .enumerate()
            .map(|(i, (path, prov, outcome, text))| ChunkRecord {
                path: (*path).into(),
                start_line: 1,
                end_line: 2,
                content_hash: format!("h{i}"),
                provenance: *prov,
                basis: Basis::Git,
                outcome: *outcome,
                text: Some((*text).into()),
            })
            .collect();
        store
            .complete_knowledge_run(
                &run,
                &records,
                &RunSummary {
                    counts: AuditCounts::default(),
                    files_scanned: 1,
                    files_skipped: 0,
                    git_available: true,
                    head_commit: None,
                },
            )
            .unwrap();
    }
}

fn plain_archive_text(bytes: &[u8]) -> String {
    let ar = read_archive(bytes, &Limits::default()).unwrap();
    let mut all = String::from_utf8_lossy(&ar.manifest.unwrap()).into_owned();
    for (p, d) in ar.files {
        all.push_str(&p);
        all.push_str(&String::from_utf8_lossy(&d));
    }
    all
}

#[tokio::test]
async fn export_without_a_key_is_a_400() {
    let a = side().await;
    a.write_repo("AGENTS.md", "rules");
    let r = a
        .export(
            json!({"name":"demo","version":"1.0.0","include":["agents"],"project_id":a.project}),
        )
        .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert!(r.text().await.unwrap().contains("anvil pack keygen"));
}

#[tokio::test]
async fn export_validates_its_request() {
    let a = side().await;
    a.keygen().await;
    for body in [
        json!({"name":"demo","version":"1.0.0","include":[]}),
        json!({"name":"Demo","version":"1.0.0","include":["agents"],"project_id":a.project}),
        json!({"name":"demo","version":"1.0","include":["agents"],"project_id":a.project}),
        json!({"name":"demo","version":"1.0.0","include":["bogus"],"project_id":a.project}),
        json!({"name":"demo","version":"1.0.0","include":["agents"]}),
        json!({"name":"demo","version":"1.0.0","include":["agents"],"project_id":a.project}),
    ] {
        assert_eq!(a.export(body).await.status(), StatusCode::BAD_REQUEST);
    }
    let missing = a
        .export(json!({"name":"demo","version":"1.0.0","include":["agents"],"project_id":"nope"}))
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn exports_hold_no_ai_chunk_and_no_env_value() {
    let a = side().await;
    a.keygen().await;
    a.seed_run(&[
        (
            "src/a.rs",
            Provenance::Human,
            ChunkOutcome::Kept,
            "human knowledge about retries",
        ),
        (
            "src/b.rs",
            Provenance::Ai,
            ChunkOutcome::Kept,
            "ai authored paragraph zebra",
        ),
    ]);
    a.write_repo("AGENTS.md", "rules");
    let bytes = a.export_ok(&["agents", "knowledge"]).await;
    let text = plain_archive_text(&bytes);
    assert!(text.contains("human knowledge about retries"));
    assert!(!text.contains("zebra"));

    a.write_repo(
        "adapters/leaky.adapter.toml",
        "schema_version = 1\nid = \"leaky\"\ndisplay_name = \"L\"\ntransport = \"mock\"\n[env]\nTOKEN = \"hunter2-value\"\n",
    );
    let r = a
        .export(
            json!({"name":"demo","version":"1.0.0","include":["adapters"],"project_id":a.project}),
        )
        .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let msg = r.text().await.unwrap();
    assert!(msg.contains("leaky.adapter.toml") && !msg.contains("hunter2"));
}

#[tokio::test]
async fn secret_named_files_and_secret_chunks_are_refused() {
    let a = side().await;
    a.keygen().await;
    a.write_repo(".kiro/steering/.env.md", "x");
    let r = a
        .export(
            json!({"name":"demo","version":"1.0.0","include":["steering"],"project_id":a.project}),
        )
        .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert!(r.text().await.unwrap().contains(".env.md"));
    std::fs::remove_file(a.fx.repo.path().join(".kiro/steering/.env.md")).unwrap();

    a.write_repo("AGENTS.md", &format!("token ghp_{}", "a".repeat(36)));
    let r = a
        .export(
            json!({"name":"demo","version":"1.0.0","include":["agents"],"project_id":a.project}),
        )
        .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    std::fs::remove_file(a.fx.repo.path().join("AGENTS.md")).unwrap();

    a.seed_run(&[(
        "src/a.rs",
        Provenance::Human,
        ChunkOutcome::Kept,
        &format!("aws AKIA{}", "ABCDEFGHIJKLMNOP"),
    )]);
    let r = a
        .export(
            json!({"name":"demo","version":"1.0.0","include":["knowledge"],"project_id":a.project}),
        )
        .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn knowledge_without_an_index_run_is_a_400() {
    let a = side().await;
    a.keygen().await;
    let r = a
        .export(
            json!({"name":"demo","version":"1.0.0","include":["knowledge"],"project_id":a.project}),
        )
        .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert!(r.text().await.unwrap().contains("index run"));
}

#[tokio::test]
async fn export_to_import_across_two_daemons_with_trust_and_search() {
    let a = side().await;
    let b = side().await;
    let key = a.keygen().await;
    a.write_repo("AGENTS.md", "# rules\n");
    a.write_repo(".kiro/steering/style.md", "style\n");
    a.write_repo(".kiro/specs/feat/tasks.md", "# Tasks\n- [ ] `1.1` First\n");
    a.write_skill("lint");
    a.seed_run(&[(
        "src/a.rs",
        Provenance::Human,
        ChunkOutcome::Kept,
        "exponential backoff for retries",
    )]);
    let bytes = a
        .export_ok(&["agents", "steering", "specs", "skills", "knowledge"])
        .await;

    let inspect = b
        .http
        .post(b.url("/v1/packs/inspect"))
        .body(bytes.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(inspect.status(), StatusCode::OK);
    let info: InspectResponse = inspect.json().await.unwrap();
    assert_eq!(info.signer.fingerprint, key.fingerprint);
    assert!(!info.signer.trusted);
    assert!(b.fx.state.store.list_trusted_keys().unwrap().is_empty());

    assert_eq!(
        b.import(bytes.clone(), None).await.status(),
        StatusCode::FORBIDDEN
    );
    let ok = b.import(bytes.clone(), Some(&key.fingerprint)).await;
    assert_eq!(ok.status(), StatusCode::CREATED);
    let done: InstallResponse = ok.json().await.unwrap();
    assert!(done.newly_trusted);
    assert_eq!(b.import(bytes, None).await.status(), StatusCode::CONFLICT);

    let list: Vec<PackInfo> = b
        .http
        .get(b.url("/v1/packs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].skills[0].name, "lint");
    assert_eq!(list[0].skills[0].description, "Does lint");
    assert!(!list[0].skills[0].enabled);

    let hits: Vec<SearchHit> = b
        .http
        .get(b.url("/v1/packs/demo/1.0.0/knowledge/search?q=backoff"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].provenance, Provenance::Human);
    // AC 32: a pack's index never reaches a project's knowledge runs.
    assert!(b.fx.state.store.list_runs(&b.project).unwrap().is_empty());
    let audit = b
        .http
        .get(b.url(&format!("/v1/projects/{}/knowledge/audit", b.project)))
        .send()
        .await
        .unwrap();
    assert_eq!(audit.status(), StatusCode::NOT_FOUND);

    for (path, want) in [
        (
            "/v1/packs/demo/1.0.0/knowledge/search?q=",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/v1/packs/demo/1.0.0/knowledge/search?q=a&limit=0",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/v1/packs/nope/1.0.0/knowledge/search?q=a",
            StatusCode::NOT_FOUND,
        ),
    ] {
        assert_eq!(
            b.http.get(b.url(path)).send().await.unwrap().status(),
            want,
            "{path}"
        );
    }

    let del = b
        .http
        .delete(b.url("/v1/packs/demo/1.0.0"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::NO_CONTENT);
    assert!(!b.fx.state.data_dir.join("packs/demo").exists());
    let del = b
        .http
        .delete(b.url("/v1/packs/demo/1.0.0"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unsigned_and_oversized_uploads_get_the_documented_statuses() {
    let b = side().await;
    assert_eq!(
        b.import(b"junk".to_vec(), None).await.status(),
        StatusCode::BAD_REQUEST
    );
    let big = vec![0u8; 64 * 1024 * 1024 + 1024];
    assert_eq!(
        b.import(big, None).await.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn trust_endpoints_add_list_and_remove() {
    let a = side().await;
    let key = a.keygen().await;
    assert_eq!(
        a.http
            .post(a.url("/v1/packs/keygen"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let add = a
        .http
        .post(a.url("/v1/packs/trust"))
        .json(&json!({"public_key": key.public_key, "label": "me"}))
        .send()
        .await
        .unwrap();
    assert_eq!(add.status(), StatusCode::CREATED);
    let again = a
        .http
        .post(a.url("/v1/packs/trust"))
        .json(&json!({"public_key": key.public_key, "label": "me"}))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), StatusCode::CONFLICT);
    let bad = a
        .http
        .post(a.url("/v1/packs/trust"))
        .json(&json!({"public_key": "ed25519:AAAA", "label": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let list: Vec<TrustedKeyInfo> = a
        .http
        .get(a.url("/v1/packs/trust"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list[0].fingerprint, key.fingerprint);
    let url = a.url(&format!("/v1/packs/trust/{}", key.fingerprint));
    assert_eq!(
        a.http.delete(&url).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        a.http.delete(&url).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_viewer_cannot_touch_packs() {
    let a = side().await;
    let viewer = client_with(&make_token(&a.fx.state, TokenScope::Viewer));
    for (method, path) in [
        (reqwest::Method::GET, "/v1/packs"),
        (reqwest::Method::POST, "/v1/packs/export"),
        (reqwest::Method::POST, "/v1/packs/import"),
        (reqwest::Method::POST, "/v1/packs/inspect"),
        (reqwest::Method::GET, "/v1/packs/trust"),
        (
            reqwest::Method::GET,
            "/v1/packs/demo/1.0.0/knowledge/search?q=a",
        ),
    ] {
        let r = viewer.request(method, a.url(path)).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path}");
    }
}
