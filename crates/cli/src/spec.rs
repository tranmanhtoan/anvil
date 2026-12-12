//! `anvil spec list` and `anvil spec run`: the `.kiro/specs/` task DAG of the current folder.
use anvil_protocol::{
    AutonomyTier, RunWaveRequest, RunWaveResponse, SpecProjectRef, SpecWaveState, SpecsResponse,
};
use anyhow::anyhow;

use crate::SpecCmd;
use crate::level1::send_json;

fn project_here() -> anyhow::Result<SpecProjectRef> {
    Ok(SpecProjectRef {
        project_id: None,
        root_path: Some(std::env::current_dir()?.to_string_lossy().into_owned()),
    })
}

fn state_label(s: SpecWaveState) -> &'static str {
    match s {
        SpecWaveState::Done => "done",
        SpecWaveState::Running => "running",
        SpecWaveState::Blocked => "failed",
        _ => "todo",
    }
}

pub async fn run(client: &reqwest::Client, base: &str, cmd: SpecCmd) -> anyhow::Result<()> {
    match cmd {
        SpecCmd::List => {
            let res: SpecsResponse = send_json(
                client
                    .post(format!("{base}/v1/specs/scan"))
                    .json(&project_here()?),
            )
            .await?;
            if res.specs.is_empty() && res.issues.is_empty() {
                println!("No specs found. Add .kiro/specs/<feature>/tasks.md to this project.");
            }
            for spec in &res.specs {
                let done = spec
                    .tasks
                    .iter()
                    .filter(|t| t.state == SpecWaveState::Done)
                    .count();
                println!(
                    "{}  ({done}/{} done, {} waves)",
                    spec.id,
                    spec.tasks.len(),
                    spec.wave_count
                );
                for t in &spec.tasks {
                    let deps = if t.depends_on.is_empty() {
                        String::new()
                    } else {
                        format!("  after {}", t.depends_on.join(", "))
                    };
                    println!(
                        "  wave {}  {:<8} {:<6} {}{deps}",
                        t.wave + 1,
                        state_label(t.state),
                        t.key,
                        t.title
                    );
                }
            }
            for issue in &res.issues {
                println!("{}  INVALID: {}", issue.spec_id, issue.message);
            }
        }
        SpecCmd::Run {
            spec,
            engine,
            all,
            autonomy,
        } => {
            let autonomy_tier = AutonomyTier::parse(&autonomy)
                .ok_or_else(|| anyhow!("invalid autonomy tier: {autonomy}"))?;
            let req = RunWaveRequest {
                project: project_here()?,
                engine_id: engine,
                autonomy_tier,
                all,
            };
            let res: RunWaveResponse = send_json(
                client
                    .post(format!("{base}/v1/specs/{spec}/run-wave"))
                    .json(&req),
            )
            .await?;
            if res.runs.is_empty() {
                println!("Nothing to run: no task of '{}' is ready.", res.spec_id);
            }
            for r in &res.runs {
                let note = r
                    .error
                    .as_deref()
                    .map(|e| format!("  {e}"))
                    .unwrap_or_default();
                println!(
                    "round {}  {:<6} {}{note}",
                    r.round,
                    r.key,
                    state_label(r.state)
                );
            }
            println!(
                "{} task(s) of '{}' still not done.",
                res.remaining, res.spec_id
            );
            if res.runs.iter().any(|r| r.state == SpecWaveState::Blocked) {
                anyhow::bail!("some tasks failed");
            }
        }
    }
    Ok(())
}
