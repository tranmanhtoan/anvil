//! `anvil team`: the engine roster, health, failover history and failover settings.

use anvil_protocol::{
    EngineView, FailoverMode, FailoverRecord, PutRosterRequest, RosterEntry, RouteSuggestRequest,
    RouteSuggestResponse, TeamSettings, TeamSettingsPatch,
};
use anyhow::{anyhow, bail};
use clap::{Args, Subcommand};

use crate::level1::send_json;

const ROLES: [&str; 4] = ["lead", "deputy", "multimodal", "member"];

#[derive(Debug, Args)]
pub struct TeamArgs {
    /// Print raw JSON instead of a table
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: TeamCmd,
}

#[derive(Debug, Subcommand)]
pub enum TeamCmd {
    /// Show every engine with its role, health and 7-day numbers
    List,
    /// Give an engine a role in the team
    Set {
        engine: String,
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(ROLES))]
        role: String,
        /// Lower numbers are tried first (0-1000, default 100)
        #[arg(long)]
        priority: Option<i64>,
        /// Keep the engine in the roster but never fail over to it
        #[arg(long, conflicts_with = "enable")]
        disable: bool,
        #[arg(long)]
        enable: bool,
    },
    /// Take an engine out of the roster
    Remove { engine: String },
    /// Show recent failovers, newest first
    Failovers {
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..=200))]
        limit: u32,
    },
    /// Show failover settings, or change the ones you pass
    Settings {
        #[arg(long, value_parser = ["auto", "off"])]
        mode: Option<String>,
        /// Consecutive failures that take an engine down (2-10)
        #[arg(long, value_parser = clap::value_parser!(u32).range(2..=10))]
        threshold: Option<u32>,
        /// Most failovers in one turn (1-3)
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=3))]
        max_depth: Option<u8>,
        /// Let a local-model engine fail over to a cloud engine
        #[arg(long)]
        allow_local_to_cloud: Option<bool>,
    },
    /// Clear an engine's failure history and mark it healthy
    Reset { engine: String },
    /// Rank the engines for a task, best first, with the reasons
    Route {
        prompt: String,
        /// The task includes an image (only multimodal engines rank)
        #[arg(long)]
        image: bool,
    },
    /// Manage the per-engine history the router learns from
    Stats {
        /// Delete all engine task statistics (the roster and health stay)
        #[arg(long, required = true)]
        reset: bool,
    },
}

fn age(seconds: i64) -> String {
    match seconds {
        s if s < 90 => format!("{s}s"),
        s if s < 5400 => format!("{}m", (s + 30) / 60),
        s => format!("{}h", (s + 1800) / 3600),
    }
}

/// One line per engine; `now` is unix seconds (for the cooldown countdown).
pub fn format_engines(views: &[EngineView], now: i64) -> String {
    let mut out = format!(
        "{:<14} {:<11} {:<9} {:<9} {:>9} {:>8} {:>8} {:>9}\n",
        "ENGINE", "ROLE", "HEALTH", "INSTALLED", "DONE/FAIL", "MEAN ms", "P95 ms", "COST"
    );
    for v in views {
        let role = match (v.role, v.enabled) {
            (Some(r), true) => r.as_str().to_string(),
            (Some(r), false) => format!("{} (off)", r.as_str()),
            (None, _) => "-".to_string(),
        };
        let mut health = v.health.status.as_str().to_string();
        if let Some(until) = v.health.cooldown_until.filter(|u| *u > now) {
            health = format!("{health} {}", age(until - now));
        }
        out.push_str(&format!(
            "{:<14} {:<11} {:<9} {:<9} {:>9} {:>8} {:>8} {:>9}\n",
            v.engine_id,
            role,
            health,
            if v.installed { "yes" } else { "no" },
            format!("{}/{}", v.stats7d.done, v.stats7d.failed),
            v.stats7d.mean_latency_ms,
            v.stats7d.p95_latency_ms,
            format!("${:.2}", v.stats7d.cost_usd),
        ));
    }
    out
}

pub fn format_failovers(rows: &[FailoverRecord]) -> String {
    if rows.is_empty() {
        return "No failovers yet.\n".to_string();
    }
    let mut out = String::new();
    for r in rows {
        let when = chrono::DateTime::from_timestamp(r.created_at, 0).map_or_else(
            || r.created_at.to_string(),
            |t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
        );
        out.push_str(&format!(
            "{when}  {} -> {}  ({})  session {} -> {}\n",
            r.from_engine, r.to_engine, r.reason, r.from_session_id, r.to_session_id
        ));
    }
    out
}

pub fn format_route(r: &RouteSuggestResponse) -> String {
    let mut out = format!("task type: {}\n", r.task_type.as_str());
    if r.ranked.is_empty() {
        out.push_str("No eligible engine.\n");
    }
    for (i, e) in r.ranked.iter().enumerate() {
        out.push_str(&format!(
            "{}. {}  score {:.2}\n",
            i + 1,
            e.engine_id,
            e.score
        ));
        for reason in &e.reasons {
            out.push_str(&format!("     {reason}\n"));
        }
    }
    out
}
pub fn format_settings(s: &TeamSettings) -> String {
    let mode = if s.failover_mode == FailoverMode::Auto {
        "auto"
    } else {
        "off"
    };
    format!(
        "failover mode        {mode}\nfail threshold       {}\nmax failover depth   {}\nlocal to cloud       {}\n",
        s.fail_threshold, s.max_depth, s.allow_local_to_cloud
    )
}

fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub async fn run(client: &reqwest::Client, base: &str, args: TeamArgs) -> anyhow::Result<()> {
    let json = args.json;
    match args.action {
        TeamCmd::List => {
            let views: Vec<EngineView> =
                send_json(client.get(format!("{base}/v1/team/engines"))).await?;
            if json {
                return print_json(&views);
            }
            print!("{}", format_engines(&views, now()));
        }
        TeamCmd::Set {
            engine,
            role,
            priority,
            disable,
            enable,
        } => {
            let enabled = if disable {
                Some(false)
            } else if enable {
                Some(true)
            } else {
                None
            };
            let entry: RosterEntry =
                send_json(client.put(format!("{base}/v1/team/roster/{engine}")).json(
                    &PutRosterRequest {
                        role,
                        enabled,
                        priority,
                    },
                ))
                .await?;
            if json {
                return print_json(&entry);
            }
            println!(
                "{} is now {}{} (priority {})",
                entry.engine_id,
                entry.role.as_str(),
                if entry.enabled { "" } else { ", disabled" },
                entry.priority
            );
        }
        TeamCmd::Remove { engine } => {
            let res = client
                .delete(format!("{base}/v1/team/roster/{engine}"))
                .send()
                .await?;
            if !res.status().is_success() {
                let status = res.status();
                let body: serde_json::Value = res.json().await.unwrap_or_default();
                match body["error"].as_str() {
                    Some(msg) => bail!("{msg}"),
                    None => bail!("anvild returned {status}"),
                }
            }
            println!("{engine} removed from the team");
        }
        TeamCmd::Failovers { limit } => {
            let rows: Vec<FailoverRecord> = send_json(
                client
                    .get(format!("{base}/v1/team/failovers"))
                    .query(&[("limit", limit)]),
            )
            .await?;
            if json {
                return print_json(&rows);
            }
            print!("{}", format_failovers(&rows));
        }
        TeamCmd::Settings {
            mode,
            threshold,
            max_depth,
            allow_local_to_cloud,
        } => {
            let patch = TeamSettingsPatch {
                failover_mode: match mode.as_deref() {
                    None => None,
                    Some("auto") => Some(FailoverMode::Auto),
                    Some("off") => Some(FailoverMode::Off),
                    Some(other) => return Err(anyhow!("unknown mode '{other}'")),
                },
                fail_threshold: threshold,
                max_depth,
                allow_local_to_cloud,
            };
            let url = format!("{base}/v1/team/settings");
            let settings: TeamSettings = if patch == TeamSettingsPatch::default() {
                send_json(client.get(url)).await?
            } else {
                send_json(client.put(url).json(&patch)).await?
            };
            if json {
                return print_json(&settings);
            }
            print!("{}", format_settings(&settings));
        }
        TeamCmd::Route { prompt, image } => {
            let res: RouteSuggestResponse =
                send_json(client.post(format!("{base}/v1/route/suggest")).json(
                    &RouteSuggestRequest {
                        prompt,
                        has_image: image,
                    },
                ))
                .await?;
            if json {
                return print_json(&res);
            }
            print!("{}", format_route(&res));
        }
        TeamCmd::Stats { reset: _ } => {
            let res = client
                .delete(format!("{base}/v1/team/stats"))
                .send()
                .await?;
            if !res.status().is_success() {
                bail!("anvild returned {}", res.status());
            }
            println!("Engine statistics cleared.");
        }
        TeamCmd::Reset { engine } => {
            let view: EngineView =
                send_json(client.post(format!("{base}/v1/team/engines/{engine}/reset-health")))
                    .await?;
            if json {
                return print_json(&view);
            }
            println!(
                "{} is {} again",
                view.engine_id,
                view.health.status.as_str()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
