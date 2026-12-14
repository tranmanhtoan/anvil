use anvil_protocol::device::{Battery, Gpu, Recommendation, Tier};
use clap::Parser;

use super::*;
use crate::{Cli, Commands};

fn parse(args: &[&str]) -> Result<DeviceArgs, clap::Error> {
    let mut argv = vec!["anvil", "device"];
    argv.extend_from_slice(args);
    Cli::try_parse_from(argv).map(|cli| match cli.command {
        Commands::Device(d) => d,
        other => panic!("not a device command: {other:?}"),
    })
}

#[test]
fn parses_the_three_forms() {
    assert!(parse(&[]).unwrap().action.is_none());
    assert!(parse(&["--json"]).unwrap().json);
    let a = parse(&["chain", "set", "chain.json"]).unwrap();
    assert!(matches!(
        a.action,
        Some(DeviceCmd::Chain { action: ChainCmd::Set { file } }) if file.to_str() == Some("chain.json")
    ));
    assert!(parse(&["chain", "set"]).is_err());
    assert!(parse(&["chain"]).is_err());
}

fn view(probe_ok: bool, chain: Option<Vec<ChainEntry>>) -> DeviceView {
    DeviceView {
        snapshot: if probe_ok {
            DeviceSnapshot {
                ram_total_mb: Some(16384),
                ram_available_mb: Some(8192),
                gpu: Some(Gpu {
                    name: "Apple Silicon".into(),
                    vram_total_mb: 16384,
                    vram_free_mb: None,
                    unified: true,
                }),
                battery: Some(Battery {
                    percent: 80,
                    charging: false,
                }),
                thermal: Some(Thermal::Fair),
            }
        } else {
            DeviceSnapshot::default()
        },
        tier: if probe_ok { Tier::Pro } else { Tier::Lite },
        recommended: vec![Recommendation {
            tier: Tier::Lite,
            model: "tiny".into(),
            approx_gb: 2.0,
            notes: "small".into(),
        }],
        chain,
        probe_ok,
    }
}

#[test]
fn formats_a_full_snapshot_and_a_chain() {
    let chain = vec![
        ChainEntry {
            model: "big".into(),
            min_battery_pct: Some(20),
            max_thermal: Some(Thermal::Fair),
            min_free_mem_mb: None,
        },
        ChainEntry {
            model: "small".into(),
            min_battery_pct: None,
            max_thermal: None,
            min_free_mem_mb: None,
        },
    ];
    let out = format_device(&view(true, Some(chain)));
    assert!(out.contains("16.0 GiB total, 8.0 GiB free"));
    assert!(out.contains("Apple Silicon (16.0 GiB unified memory)"));
    assert!(out.contains("80% discharging"));
    assert!(out.contains("tier       pro"));
    assert!(out.contains("tiny  ~2.0 GB"));
    assert!(out.contains("1. big  (battery >= 20% when discharging, thermal <= fair)"));
    assert!(out.contains("2. small\n"));
}

#[test]
fn formats_an_unreadable_machine_without_a_chain() {
    let out = format_device(&view(false, None));
    assert!(out.contains("gpu        unknown"));
    assert!(out.contains("could not be read"));
    assert!(out.contains("No fallback chain"));
}
