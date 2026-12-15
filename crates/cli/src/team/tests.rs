use anvil_protocol::{
    EngineHealth, EngineStats, EngineView, FailoverRecord, HealthStatus, HealthView, TeamRole,
    TeamSettings,
};
use clap::Parser;

use super::*;
use crate::{Cli, Commands};

fn parse(args: &[&str]) -> Result<TeamCmd, clap::Error> {
    let mut argv = vec!["anvil", "team"];
    argv.extend_from_slice(args);
    Cli::try_parse_from(argv).map(|cli| match cli.command {
        Commands::Team(t) => t.action,
        other => panic!("not a team command: {other:?}"),
    })
}

fn view(
    id: &str,
    role: Option<TeamRole>,
    status: HealthStatus,
    cooldown: Option<i64>,
) -> EngineView {
    EngineView {
        engine_id: id.into(),
        display_name: id.into(),
        vendor: "v".into(),
        installed: true,
        role,
        enabled: true,
        priority: 100,
        health: HealthView {
            status,
            consecutive_failures: 0,
            cooldown_until: cooldown,
            last_error_class: None,
        },
        stats7d: EngineStats {
            done: 9,
            failed: 1,
            mean_latency_ms: 1200,
            p95_latency_ms: 4000,
            cost_usd: 1.5,
            ..Default::default()
        },
    }
}

#[test]
fn every_subcommand_parses() {
    assert!(matches!(parse(&["list"]).unwrap(), TeamCmd::List));
    match parse(&["set", "kiro", "lead", "--priority", "5", "--disable"]).unwrap() {
        TeamCmd::Set {
            engine,
            role,
            priority,
            disable,
            enable,
        } => {
            assert_eq!(
                (engine.as_str(), role.as_str(), priority),
                ("kiro", "lead", Some(5))
            );
            assert!(disable && !enable);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        parse(&["remove", "kiro"]).unwrap(),
        TeamCmd::Remove { .. }
    ));
    assert!(matches!(
        parse(&["failovers"]).unwrap(),
        TeamCmd::Failovers { limit: 50 }
    ));
    assert!(matches!(
        parse(&["failovers", "--limit", "200"]).unwrap(),
        TeamCmd::Failovers { limit: 200 }
    ));
    match parse(&[
        "settings",
        "--mode",
        "off",
        "--threshold",
        "4",
        "--max-depth",
        "2",
        "--allow-local-to-cloud",
        "true",
    ])
    .unwrap()
    {
        TeamCmd::Settings {
            mode,
            threshold,
            max_depth,
            allow_local_to_cloud,
        } => {
            assert_eq!(
                (mode.as_deref(), threshold, max_depth, allow_local_to_cloud),
                (Some("off"), Some(4), Some(2), Some(true))
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        parse(&["reset", "kiro"]).unwrap(),
        TeamCmd::Reset { .. }
    ));
    let json = Cli::try_parse_from(["anvil", "team", "list", "--json"]).unwrap();
    assert!(matches!(
        json.command,
        Commands::Team(TeamArgs { json: true, .. })
    ));
}

#[test]
fn bad_input_is_rejected_by_the_parser() {
    assert!(parse(&["set", "kiro", "boss"]).is_err());
    assert!(parse(&["set", "kiro"]).is_err());
    assert!(parse(&["set", "kiro", "lead", "--disable", "--enable"]).is_err());
    assert!(parse(&["settings", "--mode", "sometimes"]).is_err());
    assert!(parse(&["settings", "--threshold", "1"]).is_err());
    assert!(parse(&["settings", "--threshold", "11"]).is_err());
    assert!(parse(&["settings", "--max-depth", "0"]).is_err());
    assert!(parse(&["settings", "--max-depth", "4"]).is_err());
    assert!(parse(&["failovers", "--limit", "0"]).is_err());
    assert!(parse(&["failovers", "--limit", "201"]).is_err());
    assert!(parse(&["remove"]).is_err());
}

#[test]
fn the_engine_table_shows_role_health_cooldown_and_numbers() {
    let now = 1_000;
    let table = format_engines(
        &[
            view("kiro", Some(TeamRole::Lead), HealthStatus::Healthy, None),
            view(
                "codex",
                Some(TeamRole::Deputy),
                HealthStatus::Down,
                Some(now + 600),
            ),
            view("local", None, HealthStatus::Probation, Some(now - 5)),
        ],
        now,
    );
    let lines: Vec<&str> = table.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].starts_with("ENGINE"));
    assert!(
        lines[1].starts_with("kiro") && lines[1].contains("lead") && lines[1].contains("healthy")
    );
    assert!(lines[1].contains("9/1") && lines[1].contains("1200") && lines[1].contains("$1.50"));
    assert!(lines[2].contains("deputy") && lines[2].contains("down 10m"));
    assert!(lines[3].contains(" - ") && lines[3].contains("probation"));
}

#[test]
fn failovers_and_settings_format() {
    assert_eq!(format_failovers(&[]), "No failovers yet.\n");
    let rows = [FailoverRecord {
        id: 1,
        from_session_id: "s1".into(),
        to_session_id: "s2".into(),
        from_engine: "kiro".into(),
        to_engine: "codex".into(),
        reason: "quota".into(),
        created_at: 0,
    }];
    let text = format_failovers(&rows);
    assert!(
        text.contains("1970-01-01 00:00:00 UTC")
            && text.contains("kiro -> codex")
            && text.contains("(quota)")
    );
    let s = format_settings(&TeamSettings::default());
    assert!(s.contains("auto") && s.contains("3") && s.contains("false"));
    assert_eq!(age(30), "30s");
    assert_eq!(age(600), "10m");
    assert_eq!(age(7200), "2h");
    let _ = EngineHealth::default();
}

async fn daemon() -> (String, reqwest::Client, tempfile::TempDir) {
    let data = tempfile::tempdir().unwrap();
    let adapters = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
    let state = anvil_daemon::AppState::new(data.path(), adapters).unwrap();
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", state.token).parse().unwrap(),
    );
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let app = anvil_daemon::build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, client, data)
}

fn args(action: TeamCmd) -> TeamArgs {
    TeamArgs { json: true, action }
}

#[tokio::test]
async fn team_set_then_list_and_settings_round_trip_against_a_daemon() {
    let (base, client, _data) = daemon().await;
    run(
        &client,
        &base,
        args(TeamCmd::Set {
            engine: "mock".into(),
            role: "lead".into(),
            priority: Some(7),
            disable: false,
            enable: false,
        }),
    )
    .await
    .unwrap();
    let views: Vec<EngineView> = send_json(client.get(format!("{base}/v1/team/engines")))
        .await
        .unwrap();
    let mock = views.iter().find(|v| v.engine_id == "mock").unwrap();
    assert_eq!((mock.role, mock.priority), (Some(TeamRole::Lead), 7));
    run(&client, &base, args(TeamCmd::List)).await.unwrap();

    // A second lead is refused with the daemon's message.
    let err = run(
        &client,
        &base,
        args(TeamCmd::Set {
            engine: "local".into(),
            role: "lead".into(),
            priority: None,
            disable: false,
            enable: false,
        }),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("already the lead"), "{err}");

    run(
        &client,
        &base,
        args(TeamCmd::Settings {
            mode: None,
            threshold: None,
            max_depth: Some(3),
            allow_local_to_cloud: None,
        }),
    )
    .await
    .unwrap();
    run(
        &client,
        &base,
        args(TeamCmd::Settings {
            mode: None,
            threshold: None,
            max_depth: None,
            allow_local_to_cloud: Some(true),
        }),
    )
    .await
    .unwrap();
    let s: TeamSettings = send_json(client.get(format!("{base}/v1/team/settings")))
        .await
        .unwrap();
    assert!(s.allow_local_to_cloud);
    assert_eq!(s.max_depth, 3);

    run(&client, &base, args(TeamCmd::Failovers { limit: 10 }))
        .await
        .unwrap();
    run(
        &client,
        &base,
        args(TeamCmd::Reset {
            engine: "mock".into(),
        }),
    )
    .await
    .unwrap();
    run(
        &client,
        &base,
        args(TeamCmd::Remove {
            engine: "mock".into(),
        }),
    )
    .await
    .unwrap();
    let gone = run(
        &client,
        &base,
        args(TeamCmd::Remove {
            engine: "mock".into(),
        }),
    )
    .await;
    assert!(gone.is_err());
}

#[test]
fn route_and_stats_parse() {
    assert!(matches!(
        parse(&["route", "write tests", "--image"]).unwrap(),
        TeamCmd::Route { image: true, .. }
    ));
    assert!(matches!(
        parse(&["route", "fix it"]).unwrap(),
        TeamCmd::Route { image: false, .. }
    ));
    assert!(matches!(
        parse(&["stats", "--reset"]).unwrap(),
        TeamCmd::Stats { reset: true }
    ));
    assert!(parse(&["stats"]).is_err());
}

#[test]
fn route_output_golden() {
    let r = anvil_protocol::RouteSuggestResponse {
        task_type: anvil_protocol::TaskType::Test,
        ranked: vec![anvil_protocol::RankedEngine {
            engine_id: "b".into(),
            score: 0.8123,
            reasons: vec!["success 0.83 (9/10 test tasks)".into()],
        }],
    };
    assert_eq!(
        format_route(&r),
        "task type: test\n1. b  score 0.81\n     success 0.83 (9/10 test tasks)\n"
    );
    let empty = anvil_protocol::RouteSuggestResponse {
        task_type: anvil_protocol::TaskType::Other,
        ranked: vec![],
    };
    assert_eq!(
        format_route(&empty),
        "task type: other\nNo eligible engine.\n"
    );
}
