use anvil_protocol::{FleetInstancesResponse, TokenScope, TokensResponse};
use clap::Parser;

use super::*;
use crate::{Cli, Commands};

fn parse(args: &[&str]) -> Result<Commands, clap::Error> {
    let mut argv = vec!["anvil"];
    argv.extend_from_slice(args);
    Cli::try_parse_from(argv).map(|c| c.command)
}

#[test]
fn fleet_and_token_subcommands_parse() {
    match parse(&[
        "fleet",
        "add",
        "box",
        "https://box:7700",
        "--token-stdin",
        "--ca",
        "ca.pem",
    ])
    .unwrap()
    {
        Commands::Fleet(FleetArgs {
            action:
                FleetCmd::Add {
                    name,
                    base_url,
                    token_stdin,
                    ca,
                    allow_plain_http,
                },
            ..
        }) => {
            assert_eq!(
                (name.as_str(), base_url.as_str()),
                ("box", "https://box:7700")
            );
            assert!(token_stdin && !allow_plain_http);
            assert_eq!(ca.unwrap().to_str(), Some("ca.pem"));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        parse(&["fleet", "list"]).unwrap(),
        Commands::Fleet(FleetArgs {
            action: FleetCmd::List,
            ..
        })
    ));
    assert!(matches!(
        parse(&["fleet", "status", "x"]).unwrap(),
        Commands::Fleet(FleetArgs {
            action: FleetCmd::Status { .. },
            ..
        })
    ));
    assert!(matches!(
        parse(&["fleet", "remove", "x"]).unwrap(),
        Commands::Fleet(FleetArgs {
            action: FleetCmd::Remove { .. },
            ..
        })
    ));
    // the token is never an argument value
    assert!(parse(&["fleet", "add", "box", "https://b", "--token", "secret"]).is_err());
    match parse(&["token", "create", "phone"]).unwrap() {
        Commands::Token(TokenArgs {
            action: TokenCmd::Create { label, scope },
            ..
        }) => {
            assert_eq!((label.as_str(), scope.as_str()), ("phone", "viewer"));
        }
        other => panic!("{other:?}"),
    }
    assert!(parse(&["token", "create", "x", "--scope", "root"]).is_err());
    assert!(matches!(
        parse(&["token", "revoke", "id"]).unwrap(),
        Commands::Token(TokenArgs {
            action: TokenCmd::Revoke { .. },
            ..
        })
    ));
}

#[test]
fn fleet_token_comes_from_stdin_or_env() {
    let mut stdin = "  piped-token-0123456789  \nrest\n".as_bytes();
    assert_eq!(
        read_fleet_token(true, &mut stdin, Some("env".into())).unwrap(),
        "piped-token-0123456789"
    );
    let mut empty = "".as_bytes();
    assert_eq!(
        read_fleet_token(false, &mut empty, Some(" from-env ".into())).unwrap(),
        "from-env"
    );
    assert!(read_fleet_token(false, &mut empty, None).is_err());
    assert!(read_fleet_token(true, &mut "\n".as_bytes(), None).is_err());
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

#[tokio::test]
async fn token_and_fleet_commands_against_a_daemon() {
    let (base, client, _data) = daemon().await;
    let token_args = |action| TokenArgs { json: true, action };
    run_token(
        &client,
        &base,
        token_args(TokenCmd::Create {
            label: "phone".into(),
            scope: "viewer".into(),
        }),
    )
    .await
    .unwrap();
    let list: TokensResponse = send_json(client.get(format!("{base}/v1/auth/tokens")))
        .await
        .unwrap();
    assert_eq!(list.tokens.len(), 1);
    assert_eq!(list.tokens[0].scope, TokenScope::Viewer);
    let table = format_tokens(&list);
    assert!(table.contains("phone") && table.contains("active"));
    let id = list.tokens[0].id.clone();
    run_token(&client, &base, token_args(TokenCmd::Revoke { id }))
        .await
        .unwrap();
    let list: TokensResponse = send_json(client.get(format!("{base}/v1/auth/tokens")))
        .await
        .unwrap();
    assert!(format_tokens(&list).contains("revoked"));

    let fleet_args = |action| FleetArgs { json: true, action };
    let mut stdin = "remote-token-0123456789abcdef\n".as_bytes();
    run_fleet(
        &client,
        &base,
        fleet_args(FleetCmd::Add {
            name: "self".into(),
            base_url: base.clone(),
            token_stdin: true,
            ca: None,
            allow_plain_http: false,
        }),
        &mut stdin,
    )
    .await
    .unwrap();
    let r: FleetInstancesResponse = send_json(client.get(format!("{base}/v1/fleet/instances")))
        .await
        .unwrap();
    assert_eq!(r.instances.len(), 1);
    assert!(format_instances(&r).contains("self"));
    let id = r.instances[0].id.clone();
    assert_eq!(resolve_instance(&r, &id).unwrap(), id);
    assert_eq!(resolve_instance(&r, "self").unwrap(), id);
    let err = resolve_instance(&r, "nope").unwrap_err().to_string();
    assert!(err.contains("nope") && err.contains("fleet list"), "{err}");
    // the remote is this daemon with a wrong token: reachable (health is open) and no sessions
    let st: anvil_protocol::FleetStatus =
        send_json(client.get(format!("{base}/v1/fleet/instances/{id}/status")))
            .await
            .unwrap();
    assert!(st.reachable);
    assert!(format_status(&st).starts_with("reachable"));
    run_fleet(
        &client,
        &base,
        // by name: the CLI resolves it to the id
        fleet_args(FleetCmd::Remove { id: "self".into() }),
        &mut "".as_bytes(),
    )
    .await
    .unwrap();
    let r: FleetInstancesResponse = send_json(client.get(format!("{base}/v1/fleet/instances")))
        .await
        .unwrap();
    assert!(r.instances.is_empty());
}
