//! `anvil knowledge`: index a project, read the audit report, search the kept chunks.
use std::time::Duration;

use anvil_protocol::{
    AuditReport, CurrentResponse, IndexAccepted, IndexRequest, RunState, SearchHit,
};
use anyhow::{anyhow, bail};
use clap::{Args, Subcommand};

use crate::level1::send_json;

#[derive(Debug, Args)]
pub struct KnowledgeArgs {
    /// Print raw JSON instead of a table
    #[arg(long, global = true)]
    json: bool,
    /// Project id (default: the project of the current folder)
    #[arg(long, global = true)]
    project: Option<String>,
    #[command(subcommand)]
    action: KnowledgeCmd,
}

#[derive(Debug, Subcommand)]
pub enum KnowledgeCmd {
    /// Index the project and print the audit report when it finishes
    Index {
        /// Keep chunks that look AI-written (default: leave them out)
        #[arg(long)]
        include_ai: bool,
    },
    /// Show the latest audit report, or the one of a given run
    Audit {
        #[arg(long)]
        run: Option<String>,
    },
    /// Search the indexed chunks
    Search {
        query: String,
        /// Also return AI-written chunks (needs an index run made with --include-ai)
        #[arg(long)]
        include_ai: bool,
        #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..=50))]
        limit: u32,
    },
}

fn age(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| ts.to_string())
}

/// Fixed-width text of one report.
pub fn format_report(r: &AuditReport) -> String {
    let c = &r.counts;
    let mut out = format!("run                 {} ({})\n", r.run_id, r.state.as_str());
    if let Some(e) = &r.error {
        out += &format!("error               {e}\n");
    }
    out += &format!("started             {}\n", age(r.started_at));
    if let Some(f) = r.finished_at {
        out += &format!("finished            {}\n", age(f));
    }
    out += &format!(
        "git                 {}{}\n",
        if r.git_available {
            "available"
        } else {
            "not available"
        },
        r.head_commit
            .as_deref()
            .map(|h| format!(" (HEAD {})", &h[..h.len().min(12)]))
            .unwrap_or_default()
    );
    out += &format!(
        "files scanned       {}\nfiles skipped       {}\n",
        r.files_scanned, r.files_skipped
    );
    out += &format!(
        "chunks total        {}\n  kept              {}\n  duplicates        {}\n  too short         {}\n  data files        {}\n  secret removed    {}\n  AI excluded       {}\n",
        c.chunks_total,
        c.kept,
        c.duplicates_removed,
        c.too_short_removed,
        c.data_file_removed,
        c.secret_removed,
        c.ai_authored_excluded
    );
    out += &format!(
        "labels              human {}, AI {}\nevidence            ledger {}, git {}, mixed {}, none {}\n",
        c.human_total,
        c.ai_authored_total,
        c.basis.ledger,
        c.basis.git,
        c.basis.mixed,
        c.basis.none
    );
    out
}

pub fn format_hits(hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return "No matches.\n".into();
    }
    let mut out = String::new();
    for h in hits {
        let snippet: String = h.snippet.split_whitespace().collect::<Vec<_>>().join(" ");
        let snippet: String = snippet.chars().take(100).collect();
        out += &format!(
            "{}:{}-{} [{}] {:.2}\n    {snippet}\n",
            h.path,
            h.start_line,
            h.end_line,
            h.provenance.as_str(),
            h.score
        );
    }
    out
}

fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub(crate) async fn resolve_project(
    client: &reqwest::Client,
    base: &str,
    given: Option<String>,
) -> anyhow::Result<String> {
    if let Some(p) = given {
        return Ok(p);
    }
    let cwd = std::env::current_dir()?;
    let cur: CurrentResponse = send_json(
        client
            .get(format!("{base}/v1/current"))
            .query(&[("root", cwd.to_string_lossy().as_ref())]),
    )
    .await?;
    cur.project.map(|p| p.id).ok_or_else(|| {
        anyhow!(
            "this folder is not a known project; pass --project <id> or run `anvil ask` here once"
        )
    })
}

pub async fn run(client: &reqwest::Client, base: &str, args: KnowledgeArgs) -> anyhow::Result<()> {
    let json = args.json;
    let pid = resolve_project(client, base, args.project).await?;
    match args.action {
        KnowledgeCmd::Index { include_ai } => {
            let acc: IndexAccepted = send_json(
                client
                    .post(format!("{base}/v1/projects/{pid}/knowledge/index"))
                    .json(&IndexRequest {
                        include_ai: Some(include_ai),
                        ..Default::default()
                    }),
            )
            .await?;
            let report = loop {
                let r: AuditReport = send_json(
                    client
                        .get(format!("{base}/v1/projects/{pid}/knowledge/audit"))
                        .query(&[("run_id", acc.run_id.as_str())]),
                )
                .await?;
                if r.state != RunState::Running {
                    break r;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            };
            if json {
                print_json(&report)?;
            } else {
                print!("{}", format_report(&report));
            }
            if report.state == RunState::Failed {
                bail!("indexing failed: {}", report.error.unwrap_or_default());
            }
        }
        KnowledgeCmd::Audit { run } => {
            let mut rb = client.get(format!("{base}/v1/projects/{pid}/knowledge/audit"));
            if let Some(r) = &run {
                rb = rb.query(&[("run_id", r.as_str())]);
            }
            let report: AuditReport = send_json(rb).await?;
            if json {
                return print_json(&report);
            }
            print!("{}", format_report(&report));
        }
        KnowledgeCmd::Search {
            query,
            include_ai,
            limit,
        } => {
            let hits: Vec<SearchHit> = send_json(
                client
                    .get(format!("{base}/v1/projects/{pid}/knowledge/search"))
                    .query(&[
                        ("q", query.as_str()),
                        ("limit", &limit.to_string()),
                        ("include_ai", if include_ai { "true" } else { "false" }),
                    ]),
            )
            .await?;
            if json {
                return print_json(&hits);
            }
            print!("{}", format_hits(&hits));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
