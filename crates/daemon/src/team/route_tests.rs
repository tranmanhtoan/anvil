use anvil_protocol::{
    EngineHealth, EngineView, FailoverRecord, HealthStatus, RosterEntry, TeamSettings,
};
use reqwest::StatusCode;
use serde_json::json;

use crate::test_support::{serve, state_with, write_mock_manifest};
use crate::turn::unix_now;

struct Rig {
    base: String,
    http: reqwest::Client,
    anon: reqwest::Client,
    state: crate::AppState,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn rig() -> Rig {
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    write_mock_manifest(extra.path(), "mock-a", "vendor-a");
    write_mock_manifest(extra.path(), "mock-b", "vendor-b");
    let state = state_with(data.path(), extra.path());
    let (base, http, anon) = serve(&state).await;
    Rig {
        base,
        http,
        anon,
        state,
        _dirs: (data, extra),
    }
}

impl Rig {
    async fn put_role(&self, engine: &str, body: serde_json::Value) -> reqwest::Response {
        self.http
            .put(format!("{}/v1/team/roster/{engine}", self.base))
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn put_settings(&self, body: serde_json::Value) -> reqwest::Response {
        self.http
            .put(format!("{}/v1/team/settings", self.base))
            .json(&body)
            .send()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn roster_rules_return_200_404_400_and_409() {
    let r = rig().await;
    assert_eq!(
        r.put_role("mock-a", json!({"role":"lead"})).await.status(),
        200
    );
    assert_eq!(
        r.put_role("mock-b", json!({"role":"lead"})).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        r.put_role("mock-a", json!({"role":"lead"})).await.status(),
        200
    );
    assert_eq!(
        r.put_role("nope", json!({"role":"member"})).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        r.put_role("mock-b", json!({"role":"boss"})).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        r.put_role("mock-b", json!({"role":"deputy","priority":1001}))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let ok: RosterEntry = r
        .put_role(
            "mock-b",
            json!({"role":"deputy","priority":5,"enabled":false}),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!((ok.priority, ok.enabled), (5, false));
    let url = format!("{}/v1/team/roster/mock-b", r.base);
    assert_eq!(
        r.http.delete(&url).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        r.http.delete(&url).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn engines_list_has_roster_stats_and_a_derived_probation() {
    let r = rig().await;
    r.put_role("mock-a", json!({"role":"deputy"})).await;
    let now = unix_now();
    r.state
        .store
        .insert_stat(
            "mock-a",
            None,
            anvil_protocol::TaskType::Code,
            true,
            120,
            0.25,
            now,
        )
        .unwrap();
    r.state
        .store
        .insert_stat(
            "mock-a",
            None,
            anvil_protocol::TaskType::Code,
            true,
            80,
            0.0,
            now - 8 * 86_400,
        )
        .unwrap();
    r.state
        .store
        .update_health("mock-b", now, |_| EngineHealth {
            status: HealthStatus::Down,
            consecutive_failures: 3,
            cooldown_until: Some(now - 5),
            down_count: 1,
            last_error_class: Some(anvil_protocol::FailureClass::Quota),
        })
        .unwrap();
    let views: Vec<EngineView> = r
        .http
        .get(format!("{}/v1/team/engines", r.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let a = views.iter().find(|v| v.engine_id == "mock-a").unwrap();
    assert_eq!(a.role, Some(anvil_protocol::TeamRole::Deputy));
    assert_eq!(a.vendor, "vendor-a");
    assert_eq!((a.stats7d.done, a.stats7d.mean_latency_ms), (1, 120));
    assert_eq!(a.health.status, HealthStatus::Healthy);
    let b = views.iter().find(|v| v.engine_id == "mock-b").unwrap();
    assert_eq!(b.role, None);
    assert_eq!(b.health.status, HealthStatus::Probation);
    assert_eq!(b.health.last_error_class.as_deref(), Some("quota"));
    assert!(views.iter().any(|v| v.engine_id == "mock"));
}

#[tokio::test]
async fn settings_put_is_a_merge_with_validated_ranges() {
    let r = rig().await;
    let get = || async {
        r.http
            .get(format!("{}/v1/team/settings", r.base))
            .send()
            .await
            .unwrap()
            .json::<TeamSettings>()
            .await
            .unwrap()
    };
    assert_eq!(get().await, TeamSettings::default());
    assert_eq!(r.put_settings(json!({"max_depth":3})).await.status(), 200);
    let merged: TeamSettings = r
        .put_settings(json!({"allow_local_to_cloud":true}))
        .await
        .json()
        .await
        .unwrap();
    assert!(merged.allow_local_to_cloud);
    assert_eq!(merged.max_depth, 3);
    assert_eq!(get().await, merged);
    for (t, code) in [(1, 400), (2, 200), (10, 200), (11, 400)] {
        assert_eq!(
            r.put_settings(json!({"fail_threshold":t})).await.status(),
            code,
            "threshold {t}"
        );
    }
    for (d, code) in [(0, 400), (1, 200), (3, 200), (4, 400)] {
        assert_eq!(
            r.put_settings(json!({"max_depth":d})).await.status(),
            code,
            "depth {d}"
        );
    }
    for bad in [
        json!({"bogus":1}),
        json!({"failover_mode":"sometimes"}),
        json!({"allow_local_to_cloud":"yes"}),
        json!({"fail_threshold":-1}),
    ] {
        assert_eq!(
            r.put_settings(bad.clone()).await.status(),
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    assert_eq!(
        r.put_settings(json!({"failover_mode":"off"}))
            .await
            .status(),
        200
    );
}

#[tokio::test]
async fn failovers_limit_is_validated_and_reset_health_works() {
    let r = rig().await;
    for (q, code) in [
        ("limit=0", 400),
        ("limit=201", 400),
        ("limit=1", 200),
        ("", 200),
    ] {
        let res = r
            .http
            .get(format!("{}/v1/team/failovers?{q}", r.base))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), code, "{q}");
    }
    let none: Vec<FailoverRecord> = r
        .http
        .get(format!("{}/v1/team/failovers", r.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(none.is_empty());
    r.state
        .store
        .update_health("mock-a", unix_now(), |_| EngineHealth {
            status: HealthStatus::Down,
            cooldown_until: Some(unix_now() + 600),
            ..Default::default()
        })
        .unwrap();
    let view: EngineView = r
        .http
        .post(format!("{}/v1/team/engines/mock-a/reset-health", r.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(view.health.status, HealthStatus::Healthy);
    let missing = r
        .http
        .post(format!("{}/v1/team/engines/nope/reset-health", r.base))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_team_route_requires_the_bearer_token() {
    let r = rig().await;
    let b = &r.base;
    let calls = [
        r.anon.get(format!("{b}/v1/team/engines")),
        r.anon
            .put(format!("{b}/v1/team/roster/mock-a"))
            .json(&json!({"role":"lead"})),
        r.anon.delete(format!("{b}/v1/team/roster/mock-a")),
        r.anon
            .post(format!("{b}/v1/team/engines/mock-a/reset-health")),
        r.anon.get(format!("{b}/v1/team/failovers")),
        r.anon.get(format!("{b}/v1/team/settings")),
        r.anon.put(format!("{b}/v1/team/settings")).json(&json!({})),
    ];
    for call in calls {
        assert_eq!(
            call.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
}
