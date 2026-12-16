//! Settings and gate routes over HTTP with a `ScriptedGateRunner` (no processes).
use anvil_protocol::{GateOutcome, GateView, ProjectGate, TokenScope};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::test_support::{
    Fixture, ScriptedGateRunner, client_with, gate_result, make_token, serve,
};

struct Rig {
    base: String,
    admin: reqwest::Client,
    viewer: reqwest::Client,
    anon: reqwest::Client,
    fx: Fixture,
    runner: std::sync::Arc<ScriptedGateRunner>,
    project: String,
    session: String,
}

async fn rig() -> Rig {
    let mut fx = Fixture::new(&[("mock-a", "vendor-a")]);
    let runner = ScriptedGateRunner::new();
    fx.state.gate_runner = runner.clone();
    let s = fx.session("mock-a");
    let (base, admin, anon) = serve(&fx.state).await;
    let viewer = client_with(&make_token(&fx.state, TokenScope::Viewer));
    Rig {
        base,
        admin,
        viewer,
        anon,
        runner,
        project: s.project_id,
        session: s.id,
        fx,
    }
}

fn inline(argv: &[&str]) -> Value {
    json!({ "source": "inline", "config": { "version": 1,
        "step": [{ "name": "t", "kind": "test", "argv": argv }] } })
}

impl Rig {
    fn url(&self, p: &str) -> String {
        format!("{}{p}", self.base)
    }
    fn gate_url(&self) -> String {
        self.url(&format!("/v1/projects/{}/gate", self.project))
    }
    async fn put_gate(&self, body: &Value) -> reqwest::Response {
        self.admin
            .put(self.gate_url())
            .json(body)
            .send()
            .await
            .unwrap()
    }
    async fn view(&self) -> GateView {
        self.admin
            .get(self.gate_url())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    /// The baseline of an adoption runs in the background; waits for it to land.
    async fn baseline(&self) -> ProjectGate {
        for _ in 0..100 {
            if let Some(g) = self.view().await.active.filter(|g| g.baseline.is_some()) {
                return g;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("baseline never finished");
    }
}

#[tokio::test]
async fn settings_api_defaults_merge_and_validation() {
    let r = rig().await;
    let get = || async {
        let v: Value = r
            .admin
            .get(r.url("/v1/cascade/settings"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v
    };
    let d = get().await;
    assert_eq!(
        (
            d["enabled"].clone(),
            d["threshold"].clone(),
            d["oracle_timeout_s"].clone()
        ),
        (json!(false), json!(2), json!(600))
    );
    let put = |b: Value| r.admin.put(r.url("/v1/cascade/settings")).json(&b).send();
    let ok = put(json!({ "enabled": true, "threshold": 3, "oracle_engine": "mock-a" }))
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let s = get().await;
    assert_eq!(
        (
            s["enabled"].clone(),
            s["threshold"].clone(),
            s["escalation"].clone()
        ),
        (json!(true), json!(3), json!("manual"))
    );
    assert_eq!(
        put(json!({ "oracle_engine": null }))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let s = get().await;
    assert_eq!(
        (s["oracle_engine"].clone(), s["threshold"].clone()),
        (Value::Null, json!(3))
    );
    for bad in [
        json!({ "threshold": 0 }),
        json!({ "threshold": 6 }),
        json!({ "threshold": "x" }),
        json!({ "escalation": "sometimes" }),
        json!({ "allow_cloud": "yes" }),
        json!({ "oracle_budget_usd": 0 }),
        json!({ "oracle_budget_usd": 101 }),
        json!({ "max_packet_bytes": 100 }),
        json!({ "max_packet_bytes": 200000 }),
        json!({ "max_oracle_calls_per_turn": 0 }),
        json!({ "max_oracle_calls_per_turn": 6 }),
        json!({ "oracle_timeout_s": 29 }),
        json!({ "oracle_timeout_s": 3601 }),
        json!({ "oracle_engine": "no-such-engine" }),
        json!({ "bogus": 1 }),
    ] {
        let res = put(bad.clone()).await.unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
    let raw = r
        .admin
        .put(r.url("/v1/cascade/settings"))
        .body("not json")
        .send()
        .await
        .unwrap();
    assert_eq!(raw.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        get().await["threshold"],
        json!(3),
        "a rejected patch changes nothing"
    );
    // viewer reads, cannot write; anonymous gets 401
    let vu = r.url("/v1/cascade/settings");
    assert_eq!(
        r.viewer.get(&vu).send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        r.viewer
            .put(&vu)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        r.anon.get(&vu).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn gate_get_detected_shows_a_proposal_that_is_not_active() {
    let r = rig().await;
    let v = r.view().await;
    assert!(v.active.is_none() && v.file.is_none() && v.detected.is_none());
    assert_eq!(v.trust, anvil_protocol::GateTrust::None);
    assert!(v.runnable && v.runnable_reason.is_none());
    std::fs::write(r.fx.repo.path().join("Cargo.toml"), "[package]\n").unwrap();
    let v = r.view().await;
    assert_eq!(v.detected.unwrap().steps[0].argv[0], "cargo");
    assert!(
        v.active.is_none(),
        "a proposal never becomes active by itself"
    );
    assert_eq!(r.runner.call_count(), 0);
    assert_eq!(
        r.admin
            .get(r.url("/v1/projects/nope/gate"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn gate_put_validates_and_needs_an_admin() {
    let r = rig().await;
    let cases = [
        (inline(&["bash", "-c", "x"]), StatusCode::BAD_REQUEST),
        (inline(&["/usr/bin/make"]), StatusCode::BAD_REQUEST),
        (
            json!({ "source": "magic", "config": inline(&["go"])["config"] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "source": "inline", "config": { "version": 1, "step": [], "x": 1 } }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "source": "inline" }), StatusCode::BAD_REQUEST),
    ];
    for (body, want) in cases {
        assert_eq!(r.put_gate(&body).await.status(), want, "{body}");
    }
    let big = json!({ "pad": "x".repeat(70_000) });
    assert_eq!(
        r.put_gate(&big).await.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let body = inline(&["go", "test"]);
    assert_eq!(
        r.viewer
            .put(r.gate_url())
            .json(&body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        r.viewer.delete(r.gate_url()).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        r.anon
            .put(r.gate_url())
            .json(&body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let url = r.url("/v1/projects/nope/gate");
    assert_eq!(
        r.admin.put(url).json(&body).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert!(r.view().await.active.is_none(), "nothing was adopted");
    assert_eq!(r.put_gate(&body).await.status(), StatusCode::OK);
    r.baseline().await;
    let del = r.admin.delete(r.gate_url()).send().await.unwrap();
    assert_eq!(del.status(), StatusCode::NO_CONTENT);
    assert!(r.view().await.active.is_none());
}

#[tokio::test]
async fn trust_follows_the_gate_file_without_changing_the_active_gate() {
    let r = rig().await;
    let file = r.fx.repo.path().join(".anvil/gate.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let toml = |arg: &str| {
        format!(
            "version = 1\n[[step]]\nname = \"t\"\nkind = \"test\"\nargv = [\"go\", \"{arg}\"]\n"
        )
    };
    std::fs::write(&file, toml("test")).unwrap();
    let v = r.view().await;
    assert!(v.file.is_some() && v.active.is_none());
    assert_eq!(v.trust, anvil_protocol::GateTrust::None);

    let adopted = v.file.unwrap();
    let body = json!({ "source": "file", "config": adopted });
    assert_eq!(r.put_gate(&body).await.status(), StatusCode::OK);
    r.baseline().await;
    let v = r.view().await;
    assert_eq!(v.trust, anvil_protocol::GateTrust::Trusted);
    assert!(v.active.as_ref().unwrap().file_sha256.is_some());

    std::fs::write(&file, toml("vet")).unwrap();
    let v = r.view().await;
    assert_eq!(v.trust, anvil_protocol::GateTrust::Changed);
    assert_eq!(
        v.active.unwrap().config.steps[0].argv[1],
        "test",
        "active stays the adopted copy"
    );
    assert_eq!(
        r.put_gate(&body).await.status(),
        StatusCode::CONFLICT,
        "stale body vs new file"
    );

    std::fs::write(&file, "version = 1\nbogus").unwrap();
    let v = r.view().await;
    assert!(v.file.is_none() && v.file_error.is_some());
    assert_eq!(r.put_gate(&body).await.status(), StatusCode::BAD_REQUEST);
    let inl = inline(&["go", "test"]);
    assert_eq!(r.put_gate(&inl).await.status(), StatusCode::OK);
    assert_eq!(
        r.view().await.trust,
        anvil_protocol::GateTrust::Trusted,
        "inline adoption is not file-bound"
    );
}

#[tokio::test]
async fn baseline_records_passed_failed_and_error_on_a_throwaway_worktree() {
    let r = rig().await;
    let wt_root = r.fx.state.data_dir.join("worktrees");
    let session_wt = std::fs::read_dir(&wt_root).unwrap().count();
    r.runner.push(gate_result(GateOutcome::Passed, None));
    assert_eq!(
        r.put_gate(&inline(&["go", "test"])).await.status(),
        StatusCode::OK
    );
    let g = r.baseline().await;
    assert_eq!(
        (g.baseline.as_deref(), g.baseline_failed_step.as_deref()),
        (Some("passed"), None)
    );
    let (path, project) = r.runner.calls.lock().unwrap()[0].clone();
    assert_eq!(project, r.project);
    assert!(!path.exists(), "the throwaway worktree is removed");
    assert_eq!(std::fs::read_dir(&wt_root).unwrap().count(), session_wt);

    r.runner.push(gate_result(GateOutcome::Failed, Some("t")));
    let url = r.url(&format!("/v1/projects/{}/gate/baseline", r.project));
    let g: ProjectGate = r
        .admin
        .post(&url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (g.baseline.as_deref(), g.baseline_failed_step.as_deref()),
        (Some("failed"), Some("t"))
    );

    r.runner.push(gate_result(GateOutcome::Error, None));
    let g: ProjectGate = r
        .admin
        .post(&url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(g.baseline.as_deref(), Some("error"));

    *r.runner.unrunnable.lock().unwrap() = Some("no bwrap".into());
    let calls = r.runner.call_count();
    let g: ProjectGate = r
        .admin
        .post(&url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(g.baseline.as_deref(), Some("error"));
    assert_eq!(
        r.runner.call_count(),
        calls,
        "an unrunnable host runs nothing"
    );
    let v = r.view().await;
    assert!(!v.runnable && v.runnable_reason.as_deref() == Some("no bwrap"));

    assert_eq!(
        r.viewer.post(&url).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let none = r.url("/v1/projects/nope/gate/baseline");
    assert_eq!(
        r.admin.post(none).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    // a new adoption clears the stored baseline until it runs again
    *r.runner.unrunnable.lock().unwrap() = None;
    r.runner.push(gate_result(GateOutcome::Failed, Some("t")));
    r.put_gate(&inline(&["go", "vet"])).await;
    assert_eq!(r.baseline().await.baseline.as_deref(), Some("failed"));
}

#[tokio::test]
async fn session_gate_run_reports_404_409_and_the_result() {
    let r = rig().await;
    let url = r.url(&format!("/v1/sessions/{}/gate", r.session));
    let post = |u: String| r.admin.post(u).send();
    assert_eq!(
        post(r.url("/v1/sessions/nope/gate"))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post(url.clone()).await.unwrap().status(),
        StatusCode::NOT_FOUND,
        "no active gate"
    );

    r.runner.push(gate_result(GateOutcome::Passed, None));
    r.put_gate(&inline(&["go", "test"])).await;
    r.baseline().await;
    let before = r.runner.call_count();
    r.runner.push(gate_result(GateOutcome::Failed, Some("t")));
    let res = post(url.clone()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let g: anvil_protocol::GateResult = res.json().await.unwrap();
    assert_eq!(
        (g.result, g.failed_step.as_deref()),
        (GateOutcome::Failed, Some("t"))
    );
    let s = r.fx.state.store.get_session(&r.session).unwrap();
    assert_eq!(
        r.runner.calls.lock().unwrap()[before].0,
        std::path::PathBuf::from(&s.worktree_path)
    );

    *r.runner.unrunnable.lock().unwrap() = Some("nope".into());
    let res = post(url.clone()).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert!(res.text().await.unwrap().contains("gate_unavailable"));
    *r.runner.unrunnable.lock().unwrap() = None;

    r.fx.state
        .store
        .insert_run(&anvil_store::NewRun {
            id: "run-1",
            session_id: &r.session,
            project_id: &r.project,
            engine_id: "mock-a",
            task_type: "code",
            threshold: 2,
            base_sha: "abc",
            started_at: 1,
        })
        .unwrap();
    let calls = r.runner.call_count();
    let res = post(url.clone()).await.unwrap();
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert!(res.text().await.unwrap().contains("cascade running"));
    assert_eq!(
        r.runner.call_count(),
        calls,
        "a running cascade owns the directory"
    );
    assert_eq!(
        r.viewer.post(&url).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}
