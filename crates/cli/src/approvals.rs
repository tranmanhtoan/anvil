//! Approvals from the terminal: `anvil ask` asks you while it waits, and
//! `anvil approvals|approve|deny` work from another terminal.
use std::collections::HashSet;
use std::io::{BufRead, IsTerminal, Write};
use std::time::Duration;

use anvil_protocol::{Approval, ApprovalsResponse, ResolveApprovalRequest};
use anyhow::bail;
use chrono::{DateTime, Utc};

use crate::level1::send_json;

pub fn describe(a: &Approval) -> String {
    format!("{} ({}): {}", a.tool_name, a.category, a.subject)
}

/// `y`/`yes` approve; anything else (including an empty line) denies.
pub fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

async fn pending(client: &reqwest::Client, base: &str) -> anyhow::Result<Vec<Approval>> {
    let r: ApprovalsResponse = send_json(
        client
            .get(format!("{base}/v1/approvals"))
            .query(&[("status", "pending")]),
    )
    .await?;
    Ok(r.approvals)
}

async fn resolve_id(
    client: &reqwest::Client,
    base: &str,
    id: &str,
    approve: bool,
) -> anyhow::Result<Approval> {
    send_json(
        client
            .post(format!("{base}/v1/approvals/{id}/resolve"))
            .json(&ResolveApprovalRequest {
                approve,
                note: None,
                remember: false,
            }),
    )
    .await
}

/// Reads one line on a thread of its own, so a prompt nobody answers cannot keep the process
/// alive after the turn finished.
fn read_line() -> tokio::sync::oneshot::Receiver<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        let _ = tx.send(line);
    });
    rx
}

/// Runs next to a turn that may stall on approvals: asks about every approval raised since
/// `since`. Never returns on its own; the caller drops it when the turn ends.
pub async fn watch(
    client: &reqwest::Client,
    base: &str,
    since: DateTime<Utc>,
) -> anyhow::Result<()> {
    let interactive = std::io::stdin().is_terminal();
    let mut seen: HashSet<String> = HashSet::new();
    loop {
        tokio::time::sleep(Duration::from_millis(600)).await;
        let Ok(list) = pending(client, base).await else {
            continue;
        };
        for a in list {
            if a.created_at < since || !seen.insert(a.id.clone()) {
                continue;
            }
            if !interactive {
                eprintln!(
                    "Waiting for approval of {}.\n  Approve with `anvil approve {}` (or deny with `anvil deny {}`), or use the web UI.",
                    describe(&a),
                    short(&a.id),
                    short(&a.id)
                );
                continue;
            }
            eprint!(
                "\nThe agent wants to: {}\nType y and press Enter to allow; just Enter denies. Allow? [y/N] ",
                describe(&a)
            );
            let _ = std::io::stderr().flush();
            let answer = read_line().await.unwrap_or_default();
            // It may have been resolved elsewhere (the web UI) while the question was open.
            if let Err(e) = resolve_id(client, base, &a.id, is_yes(&answer)).await {
                eprintln!("(not recorded: {e})");
            }
        }
    }
}

pub async fn list(client: &reqwest::Client, base: &str) -> anyhow::Result<()> {
    let items = pending(client, base).await?;
    if items.is_empty() {
        println!("Nothing is waiting for approval.");
    }
    for a in items {
        println!("{}  {}", short(&a.id), describe(&a));
    }
    Ok(())
}

/// `id` may be the 8 characters shown by `anvil approvals` (the end of the id) or a prefix.
pub async fn decide(
    client: &reqwest::Client,
    base: &str,
    id: &str,
    approve: bool,
) -> anyhow::Result<()> {
    let items = pending(client, base).await?;
    let matches: Vec<&Approval> = items
        .iter()
        .filter(|a| a.id.starts_with(id) || a.id.ends_with(id))
        .collect();
    let target = match matches.as_slice() {
        [one] => *one,
        [] => bail!("no pending approval starts with '{id}'. See `anvil approvals`."),
        _ => bail!("'{id}' matches several approvals; type more of the id."),
    };
    resolve_id(client, base, &target.id, approve).await?;
    println!(
        "{} {}",
        if approve { "Approved:" } else { "Denied:" },
        describe(target)
    );
    Ok(())
}

/// Last 8 characters of an approval id. Ids are UUIDv7, whose first characters are a
/// timestamp, so approvals made close together share their prefix but not their end.
fn short(id: &str) -> &str {
    &id[id.len().saturating_sub(8)..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_yes_approves() {
        for yes in ["y", "Y", "yes", " YES \n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "n", "no", "maybe", "\n"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }
}
