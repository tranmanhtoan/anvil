//! `anvil device`: what this machine can run, and the model fallback chain.
use anvil_protocol::device::{ChainEntry, DeviceSnapshot, DeviceView, Thermal};
use anyhow::Context;
use clap::{Args, Subcommand};

use crate::level1::send_json;

#[derive(Debug, Args)]
pub struct DeviceArgs {
    /// Print raw JSON instead of a summary
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Option<DeviceCmd>,
}

#[derive(Debug, Subcommand)]
pub enum DeviceCmd {
    /// Show or replace the model fallback chain
    Chain {
        #[command(subcommand)]
        action: ChainCmd,
    },
}

#[derive(Debug, Subcommand)]
pub enum ChainCmd {
    /// Replace the chain with the JSON list in a file
    Set { file: std::path::PathBuf },
}

fn gib(mb: u64) -> String {
    format!("{:.1} GiB", mb as f64 / 1024.0)
}

fn thermal(t: Thermal) -> &'static str {
    match t {
        Thermal::Nominal => "nominal",
        Thermal::Fair => "fair",
        Thermal::Serious => "serious",
        Thermal::Critical => "critical",
    }
}

fn unknown<T>(v: Option<T>, f: impl FnOnce(T) -> String) -> String {
    v.map_or_else(|| "unknown".to_string(), f)
}

fn format_snapshot(s: &DeviceSnapshot) -> String {
    let gpu = unknown(s.gpu.as_ref(), |g| {
        let kind = if g.unified { "unified memory" } else { "VRAM" };
        format!("{} ({} {kind})", g.name, gib(g.vram_total_mb))
    });
    let battery = unknown(s.battery, |b| {
        format!(
            "{}% {}",
            b.percent,
            if b.charging {
                "charging"
            } else {
                "discharging"
            }
        )
    });
    format!(
        "memory     {} total, {} free\ngpu        {gpu}\nbattery    {battery}\nthermal    {}\n",
        unknown(s.ram_total_mb, gib),
        unknown(s.ram_available_mb, gib),
        unknown(s.thermal, |t| thermal(t).to_string()),
    )
}

fn format_chain_entry(e: &ChainEntry) -> String {
    let mut conds = Vec::new();
    if let Some(p) = e.min_battery_pct {
        conds.push(format!("battery >= {p}% when discharging"));
    }
    if let Some(t) = e.max_thermal {
        conds.push(format!("thermal <= {}", thermal(t)));
    }
    if let Some(m) = e.min_free_mem_mb {
        conds.push(format!("free memory >= {}", gib(m)));
    }
    if conds.is_empty() {
        e.model.clone()
    } else {
        format!("{}  ({})", e.model, conds.join(", "))
    }
}

pub fn format_device(v: &DeviceView) -> String {
    let mut out = format_snapshot(&v.snapshot);
    out.push_str(&format!("tier       {}\n", v.tier.as_str()));
    if !v.probe_ok {
        out.push_str("note       the machine could not be read; the tier is a safe default\n");
    }
    out.push_str("\nRecommended models:\n");
    for r in &v.recommended {
        out.push_str(&format!(
            "  {:<8} {}  ~{:.1} GB  {}\n",
            r.tier.as_str(),
            r.model,
            r.approx_gb,
            r.notes
        ));
    }
    match &v.chain {
        None => out.push_str("\nNo fallback chain; the local engine uses ANVIL_LOCAL_MODEL.\n"),
        Some(chain) => {
            out.push_str("\nFallback chain (first that fits is used):\n");
            for (i, e) in chain.iter().enumerate() {
                out.push_str(&format!("  {}. {}\n", i + 1, format_chain_entry(e)));
            }
        }
    }
    out
}

pub async fn run(client: &reqwest::Client, base: &str, args: DeviceArgs) -> anyhow::Result<()> {
    match args.action {
        None => {
            let view: DeviceView = send_json(client.get(format!("{base}/v1/device"))).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                print!("{}", format_device(&view));
            }
        }
        Some(DeviceCmd::Chain {
            action: ChainCmd::Set { file },
        }) => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("cannot read {}", file.display()))?;
            let chain: Vec<ChainEntry> = serde_json::from_str(&text)
                .with_context(|| format!("{} is not a valid chain", file.display()))?;
            let saved: Vec<ChainEntry> =
                send_json(client.put(format!("{base}/v1/device/chain")).json(&chain)).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&saved)?);
            } else {
                println!("Saved a chain of {} models.", saved.len());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
