use std::sync::{Arc, Mutex};

use anvil_local_harness::LocalConfig;
use anvil_local_harness::device::{DeviceService, FakeProbe, Selection};
use anvil_local_harness::wire::WireKind;
use anvil_protocol::device::{Battery, ChainEntry, DeviceSnapshot, DeviceView, Tier};
use anvil_protocol::{EventKind, Session};
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::AppState;
use crate::test_support::{init_git_repo, make_session, serve, state_with};
use crate::turn::{Hop, execute_turn};

type Requests = Arc<Mutex<Vec<Value>>>;

/// A model server that records each request and answers with `finish_task`.
async fn fake_model() -> (String, Requests) {
    let reqs: Requests = Arc::default();
    let app = Router::new()
        .route(
            "/api/chat",
            post(|State(r): State<Requests>, Json(b): Json<Value>| async move {
                r.lock().unwrap().push(b);
                let call = json!({"message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"finish_task","arguments":{"summary":"done"}}}]},"done":false});
                let end = json!({"message":{"role":"assistant","content":""},"done":true,"prompt_eval_count":10,"eval_count":5});
                format!("{call}\n{end}\n")
            }),
        )
        .with_state(reqs.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, reqs)
}

fn entry(model: &str, min_battery: Option<u8>) -> ChainEntry {
    ChainEntry {
        model: model.into(),
        min_battery_pct: min_battery,
        max_thermal: None,
        min_free_mem_mb: None,
    }
}

fn battery(percent: u8, charging: bool) -> DeviceSnapshot {
    DeviceSnapshot {
        ram_total_mb: Some(16384),
        battery: Some(Battery { percent, charging }),
        ..Default::default()
    }
}

struct Rig {
    state: AppState,
    probe: Arc<FakeProbe>,
    reqs: Requests,
    repo: tempfile::TempDir,
    _data: tempfile::TempDir,
    _extra: tempfile::TempDir,
}

async fn rig() -> Rig {
    let repo = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    init_git_repo(repo.path());
    let mut state = state_with(data.path(), extra.path());
    let (base, reqs) = fake_model().await;
    *state.local_override.lock().unwrap() = Some(LocalConfig {
        base_url: base,
        model: Some("env-model".into()),
        wire: WireKind::Ollama,
        ..Default::default()
    });
    let probe = Arc::new(FakeProbe::new(battery(80, true)));
    state.device = Arc::new(DeviceService::new(probe.clone()));
    Rig {
        state,
        probe,
        reqs,
        repo,
        _data: data,
        _extra: extra,
    }
}

impl Rig {
    fn set_chain(&self, chain: &[ChainEntry]) {
        self.state
            .store
            .set_setting(
                "device.fallback_chain",
                &serde_json::to_string(chain).unwrap(),
            )
            .unwrap();
    }

    fn session(&self) -> Session {
        make_session(&self.state, self.repo.path(), "local", None)
    }

    async fn turn(&self, s: &Session, new_wave: bool) {
        let fresh = self.state.store.get_session(&s.id).unwrap();
        let hop = Hop {
            new_wave,
            ..Hop::default()
        };
        execute_turn(&self.state, fresh, "do it".into(), hop)
            .await
            .map_err(|e| e.api)
            .unwrap();
    }

    fn models(&self) -> Vec<String> {
        self.reqs
            .lock()
            .unwrap()
            .iter()
            .map(|r| r["model"].as_str().unwrap().to_string())
            .collect()
    }

    fn switches(&self, s: &Session) -> Vec<Value> {
        self.state
            .store
            .list_events(&s.id, 0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == EventKind::ModelSwitch)
            .map(|e| e.payload)
            .collect()
    }
}

#[tokio::test]
async fn no_chain_leaves_the_env_model_exactly_as_phase_1() {
    let r = rig().await;
    let s = r.session();
    assert_eq!(
        r.state.local_config(None).model.as_deref(),
        Some("env-model")
    );
    let (_, picked) = r.state.resolve_adapter_for(&s, true).await.unwrap();
    assert!(picked.is_none());
    r.turn(&s, false).await;
    assert_eq!(r.models(), ["env-model"]);
    assert!(r.switches(&s).is_empty());
}

#[tokio::test]
async fn chain_model_reaches_the_wire_and_switches_are_logged_once() {
    let r = rig().await;
    r.set_chain(&[entry("big", Some(20)), entry("small", None)]);
    let s = r.session();
    r.turn(&s, false).await; // charging at 80%: big (first turn of the session)
    r.probe.set(battery(15, false));
    r.turn(&s, false).await; // downgrade is immediate
    r.turn(&s, false).await; // same model: no event
    assert_eq!(r.models(), ["big", "small", "small"]);
    let switches = r.switches(&s);
    assert_eq!(switches.len(), 1);
    assert_eq!(switches[0]["from"], "big");
    assert_eq!(switches[0]["to"], "small");
    assert!(
        switches[0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("downgrade")
    );

    // AC 17: the bytes ahead of the history are the same on turn 1 and turn 3.
    let reqs = r.reqs.lock().unwrap();
    assert_eq!(reqs[0]["messages"][0], reqs[2]["messages"][0]);
    assert_eq!(reqs[0]["tools"], reqs[2]["tools"]);
}

#[tokio::test]
async fn a_long_session_upgrades_only_on_a_new_wave() {
    let r = rig().await;
    r.state
        .store
        .set_setting("device.upgrade_hold_s", "0")
        .unwrap();
    r.set_chain(&[entry("big", Some(20)), entry("small", None)]);
    let s = r.session();
    r.probe.set(battery(15, false));
    r.turn(&s, false).await;
    r.probe.set(battery(80, true));
    r.turn(&s, false).await; // device recovered, but this is not a wave boundary
    r.turn(&s, true).await;
    assert_eq!(r.models(), ["small", "small", "big"]);
    assert_eq!(r.switches(&s).len(), 1);
}

#[tokio::test]
async fn a_new_session_upgrades_at_once_because_state_is_device_wide() {
    let r = rig().await;
    r.state
        .store
        .set_setting("device.upgrade_hold_s", "0")
        .unwrap();
    r.set_chain(&[entry("big", Some(20)), entry("small", None)]);
    let first = r.session();
    r.probe.set(battery(15, false));
    r.turn(&first, false).await;
    r.probe.set(battery(80, true));
    let (_, observed) = r.state.resolve_adapter_for(&first, false).await.unwrap();
    assert_eq!(
        observed.map(|s: Selection| s.model).as_deref(),
        Some("small")
    );
    let second = r.session();
    r.turn(&second, false).await; // first turn of a session counts as a wave boundary
    assert_eq!(r.models().last().map(String::as_str), Some("big"));
}

async fn http_rig() -> (Rig, String, reqwest::Client, reqwest::Client) {
    let r = rig().await;
    let (base, http, anon) = serve(&r.state).await;
    (r, base, http, anon)
}

#[tokio::test]
async fn get_device_reports_tier_and_probe_failure_is_still_200() {
    let (r, base, http, anon) = http_rig().await;
    r.probe.set(DeviceSnapshot {
        ram_total_mb: Some(131072),
        ..Default::default()
    });
    let res = http.get(format!("{base}/v1/device")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let view: DeviceView = res.json().await.unwrap();
    assert_eq!(
        (view.tier, view.probe_ok, view.chain),
        (Tier::Max, true, None)
    );
    assert!(!view.recommended.is_empty());

    r.probe.set(DeviceSnapshot::default());
    let res = http.get(format!("{base}/v1/device")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let view: DeviceView = res.json().await.unwrap();
    assert_eq!((view.tier, view.probe_ok), (Tier::Lite, false));

    let status = anon
        .get(format!("{base}/v1/device"))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn put_chain_validates_and_persists_across_restart() {
    let (r, base, http, _) = http_rig().await;
    let url = format!("{base}/v1/device/chain");
    for bad in [
        json!([]),
        json!([{"model":"a","min_battery_pct":10}]),
        json!([{"model":"a"},{"model":"a"}]),
        json!([{"model":"a","bogus":1},{"model":"b"}]),
        json!({"model":"a"}),
    ] {
        let res = http.put(&url).json(&bad).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
    let good = json!([{"model":"big","min_battery_pct":20},{"model":"small"}]);
    let res = http.put(&url).json(&good).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let view: DeviceView = http
        .get(format!("{base}/v1/device"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(view.chain.unwrap().len(), 2);

    // A new `AppState` over the same data dir still has the chain.
    let reopened = state_with(r.state.data_dir.as_path(), r._extra.path());
    assert_eq!(super::load_chain(&reopened).unwrap().len(), 2);
}

#[cfg(debug_assertions)]
#[test]
fn file_probe_reads_a_snapshot_and_degrades_to_empty() {
    use anvil_local_harness::device::DeviceProbe;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fake.json");
    let probe = super::FileProbe(path.clone());
    assert_eq!(probe.snapshot(), DeviceSnapshot::default());
    std::fs::write(&path, serde_json::to_string(&battery(42, false)).unwrap()).unwrap();
    assert_eq!(probe.snapshot(), battery(42, false));
    std::fs::write(&path, "not json").unwrap();
    assert_eq!(probe.snapshot(), DeviceSnapshot::default());
}
