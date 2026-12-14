use anvil_protocol::{AuditCounts, BasisCounts, IndexParams, Provenance};
use clap::Parser;

use super::*;
use crate::{Cli, Commands};

fn parse(args: &[&str]) -> Result<KnowledgeArgs, clap::Error> {
    let mut argv = vec!["anvil", "knowledge"];
    argv.extend_from_slice(args);
    Cli::try_parse_from(argv).map(|cli| match cli.command {
        Commands::Knowledge(k) => k,
        other => panic!("not a knowledge command: {other:?}"),
    })
}

fn report() -> AuditReport {
    AuditReport {
        run_id: "run-1".into(),
        state: RunState::Done,
        error: None,
        started_at: 0,
        finished_at: Some(5),
        head_commit: Some("0123456789abcdef".into()),
        git_available: true,
        files_scanned: 8,
        files_skipped: 0,
        counts: AuditCounts {
            chunks_total: 8,
            kept: 3,
            duplicates_removed: 1,
            too_short_removed: 1,
            data_file_removed: 1,
            secret_removed: 1,
            ai_authored_excluded: 1,
            ai_authored_total: 1,
            human_total: 6,
            basis: BasisCounts {
                ledger: 0,
                git: 7,
                mixed: 0,
                none: 0,
            },
        },
        params: IndexParams::default(),
    }
}

#[test]
fn subcommands_parse() {
    let a = parse(&["index", "--include-ai", "--project", "p1"]).unwrap();
    assert_eq!(a.project.as_deref(), Some("p1"));
    assert!(matches!(a.action, KnowledgeCmd::Index { include_ai: true }));
    let a = parse(&["audit", "--run", "r1", "--json"]).unwrap();
    assert!(a.json);
    assert!(matches!(a.action, KnowledgeCmd::Audit { run: Some(_) }));
    match parse(&["search", "needle", "--limit", "5"]).unwrap().action {
        KnowledgeCmd::Search {
            query,
            include_ai,
            limit,
        } => assert_eq!((query.as_str(), include_ai, limit), ("needle", false, 5)),
        other => panic!("{other:?}"),
    }
    assert!(parse(&["search", "x", "--limit", "0"]).is_err());
    assert!(parse(&["search", "x", "--limit", "51"]).is_err());
    assert!(parse(&["search"]).is_err());
}

#[test]
fn the_report_table_is_stable() {
    let expected = "\
run                 run-1 (done)
started             1970-01-01 00:00:00 UTC
finished            1970-01-01 00:00:05 UTC
git                 available (HEAD 0123456789ab)
files scanned       8
files skipped       0
chunks total        8
  kept              3
  duplicates        1
  too short         1
  data files        1
  secret removed    1
  AI excluded       1
labels              human 6, AI 1
evidence            ledger 0, git 7, mixed 0, none 0
";
    assert_eq!(format_report(&report()), expected);
}

#[test]
fn hits_format_and_json_round_trip() {
    let hits = vec![SearchHit {
        path: "a.rs".into(),
        start_line: 1,
        end_line: 4,
        provenance: Provenance::Human,
        score: 1.5,
        snippet: "line one\n  line two".into(),
    }];
    assert_eq!(
        format_hits(&hits),
        "a.rs:1-4 [human] 1.50\n    line one line two\n"
    );
    assert_eq!(format_hits(&[]), "No matches.\n");
    let json = serde_json::to_string(&report()).unwrap();
    assert_eq!(
        serde_json::from_str::<AuditReport>(&json).unwrap(),
        report()
    );
}

#[tokio::test]
async fn index_audit_and_search_against_a_daemon() {
    let data = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.org"],
        &["config", "user.name", "T"],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(
        repo.path().join("notes.md"),
        "A paragraph about zebra crossings that is long enough to pass the chunk length rule.\n",
    )
    .unwrap();
    let adapters = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
    let state = anvil_daemon::AppState::new(data.path(), adapters).unwrap();
    let project = state
        .store
        .create_project("p", repo.path().to_string_lossy(), "main")
        .unwrap();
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

    let cmd = |action| KnowledgeArgs {
        json: true,
        project: Some(project.id.clone()),
        action,
    };
    run(
        &client,
        &base,
        cmd(KnowledgeCmd::Index { include_ai: false }),
    )
    .await
    .unwrap();
    run(&client, &base, cmd(KnowledgeCmd::Audit { run: None }))
        .await
        .unwrap();
    run(
        &client,
        &base,
        cmd(KnowledgeCmd::Search {
            query: "zebra".into(),
            include_ai: false,
            limit: 5,
        }),
    )
    .await
    .unwrap();
    // The daemon's refusal reaches the user as its own message.
    let err = run(
        &client,
        &base,
        cmd(KnowledgeCmd::Search {
            query: "zebra".into(),
            include_ai: true,
            limit: 5,
        }),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("include_ai=true"), "{err}");
}
