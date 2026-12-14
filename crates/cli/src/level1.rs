//! Level-1 commands (`ask`, `apply`, `rewind`, `tier`) and daemon auto-start.
//! Output is plain language: no UUIDs or 40-char SHAs.
use std::path::Path;
use std::time::Duration;

use anvil_protocol::{
    ApplySessionResponse, AskRequest, AskResponse, CurrentResponse, EventKind, RewindRequest,
    Session, SessionEvent, SettingsResponse, UpdateSettingsRequest, UxTier,
};
use anyhow::{Context, bail};
use serde::de::DeserializeOwned;

/// Sends a request and decodes JSON, surfacing the daemon's `{"error": ...}` message on failure.
pub async fn send_json<T: DeserializeOwned>(rb: reqwest::RequestBuilder) -> anyhow::Result<T> {
    let res = rb.send().await?;
    let status = res.status();
    if status.is_success() {
        return Ok(res.json().await?);
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        // Let main print the token hint.
        return Err(res.error_for_status().unwrap_err().into());
    }
    let body: serde_json::Value = res.json().await.unwrap_or_default();
    match body["error"].as_str() {
        Some(msg) => bail!("{msg}"),
        None => bail!("anvild returned {status}"),
    }
}

/// Starts a sibling `anvild` when nothing answers on a loopback `base` URL.
pub async fn ensure_daemon(base: &str, data_dir: &Path) -> anyhow::Result<()> {
    let probe = reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .build()?;
    let health = format!("{base}/v1/health");
    if probe.get(&health).send().await.is_ok() {
        return Ok(());
    }
    let url = reqwest::Url::parse(base).with_context(|| format!("invalid daemon URL {base}"))?;
    if !matches!(url.host_str(), Some("127.0.0.1" | "localhost")) {
        bail!("anvild is not reachable at {base}");
    }
    let port = url.port_or_known_default().unwrap_or(7700);
    let exe =
        std::env::current_exe()?.with_file_name(format!("anvild{}", std::env::consts::EXE_SUFFIX));
    if !exe.is_file() {
        bail!(
            "anvild is not running at {base}, and {} was not found to start it",
            exe.display()
        );
    }
    std::fs::create_dir_all(data_dir)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("anvild.log"))?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--bind")
        .arg(format!("127.0.0.1:{port}"))
        .arg("--data-dir")
        .arg(data_dir)
        // Not the caller's CWD: a project's own `adapters/` folder must not leak in.
        .arg("--adapters-dir")
        .arg(data_dir.join("adapters"))
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    detach(&mut cmd);
    cmd.spawn()
        .with_context(|| format!("failed to start {}", exe.display()))?;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if probe.get(&health).send().await.is_ok() {
            eprintln!(
                "Started anvild on 127.0.0.1:{port} (log: {}).",
                data_dir.join("anvild.log").display()
            );
            return Ok(());
        }
    }
    bail!("started {} but it did not answer within 5 s", exe.display())
}

/// Lets the daemon outlive this CLI process and its console.
#[cfg(windows)]
fn detach(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    // std spawns with bInheritHandles=TRUE, so every inheritable handle this process holds
    // leaks into the daemon. Our own stdio pipes would then stay open until the daemon exits,
    // hanging anyone who reads `anvil`'s output (`anvil ask ... | more`, scripts). The daemon
    // gets explicit stdio, so clear the flag on ours first.
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain Win32 calls on this process's own std handles; failure is harmless.
        unsafe {
            let h = GetStdHandle(id);
            if !h.is_null() {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
    // A hidden console of its own (not DETACHED_PROCESS): the daemon survives this terminal
    // closing, and engine CLIs it spawns still get a console. Under DETACHED_PROCESS,
    // `kiro-cli acp` exits before answering `initialize`.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(unix)]
fn detach(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

fn cwd() -> anyhow::Result<String> {
    Ok(std::env::current_dir()?.to_string_lossy().into_owned())
}

async fn current(client: &reqwest::Client, base: &str) -> anyhow::Result<Option<Session>> {
    let root = cwd()?;
    let r: CurrentResponse = send_json(
        client
            .get(format!("{base}/v1/current"))
            .query(&[("root", root.as_str())]),
    )
    .await?;
    Ok(r.session)
}

pub async fn ask(
    client: &reqwest::Client,
    base: &str,
    prompt: String,
    engine: Option<String>,
    new_session: bool,
) -> anyhow::Result<()> {
    let req = AskRequest {
        root_path: cwd()?,
        prompt,
        engine_id: engine,
        new_session,
    };
    // The turn can stall on an approval (an agent wants to edit a file at the default tier);
    // `watch` asks you in this terminal until the turn is done.
    let started = chrono::Utc::now() - chrono::Duration::seconds(2);
    let turn = send_json::<AskResponse>(client.post(format!("{base}/v1/ask")).json(&req));
    let r = tokio::select! {
        r = turn => r?,
        w = crate::approvals::watch(client, base, started) => {
            w?;
            anyhow::bail!("approval watcher stopped unexpectedly");
        }
    };
    if let Some(f) = &r.turn.failover {
        println!(
            "{} failed ({}), so {} took over. See `anvil team failovers`.",
            f.from_engine, f.reason, f.to_engine
        );
    }
    if r.created_session {
        println!(
            "Started a new session in {} with {} (autonomy: {}).",
            r.project.name,
            r.session.engine_id,
            r.session.autonomy_tier.as_str()
        );
    }
    let text: String = r
        .turn
        .events
        .iter()
        .filter(|e| e.kind == EventKind::TextDelta && e.payload.get("thinking").is_none())
        .filter_map(|e| e.payload["text"].as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !text.trim().is_empty() {
        println!("\n{}\n", text.trim());
    }
    let changed: Vec<String> = r
        .turn
        .events
        .iter()
        .rev()
        .find(|e| e.kind == EventKind::TurnComplete)
        .and_then(|e| e.payload["changed_files"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    if changed.is_empty() {
        println!("No files changed.");
    } else {
        println!("Changed in the sandbox (your folder is untouched):");
        for f in &changed {
            println!("  {f}");
        }
        println!(
            "\nNext: `anvil apply` copies these into your folder, `anvil rewind` undoes this step."
        );
    }
    Ok(())
}

pub async fn apply(client: &reqwest::Client, base: &str) -> anyhow::Result<()> {
    let Some(session) = current(client, base).await? else {
        println!("Nothing to apply: this folder has no open session. Start one with `anvil ask`.");
        return Ok(());
    };
    let r: ApplySessionResponse =
        send_json(client.post(format!("{base}/v1/sessions/{}/apply", session.id))).await?;
    if !r.applied {
        println!("No changes to apply.");
        return Ok(());
    }
    println!("Applied {} file(s) to your folder:", r.files.len());
    for f in &r.files {
        println!("  {f}");
    }
    println!("\nThey are not committed. Review with `git diff`, then commit when ready.");
    Ok(())
}

/// The shadow SHA to restore for "undo the last step", or `None` when nothing is left.
/// Steps are the pre-turn snapshots (`TurnStart`). After a rewind, the position is the
/// snapshot that rewind restored.
pub fn rewind_target(events: &[SessionEvent]) -> Option<String> {
    let starts: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == EventKind::TurnStart)
        .filter_map(|e| e.shadow_sha.as_deref())
        .collect();
    let last = events.iter().rev().find(|e| e.shadow_sha.is_some())?;
    let pos = if last.kind == EventKind::Rewind {
        let restored = last.payload["restored_sha"].as_str()?;
        starts.iter().rposition(|s| *s == restored)?
    } else {
        starts.len()
    };
    pos.checked_sub(1).map(|i| starts[i].to_string())
}

pub async fn rewind(client: &reqwest::Client, base: &str) -> anyhow::Result<()> {
    let Some(session) = current(client, base).await? else {
        println!("Nothing to rewind: this folder has no open session.");
        return Ok(());
    };
    let events: Vec<SessionEvent> =
        send_json(client.get(format!("{base}/v1/sessions/{}/events", session.id))).await?;
    let Some(target) = rewind_target(&events) else {
        println!("Nothing to rewind: the sandbox is already at its starting point.");
        return Ok(());
    };
    let _: serde_json::Value = send_json(
        client
            .post(format!("{base}/v1/sessions/{}/rewind", session.id))
            .json(&RewindRequest { target_sha: target }),
    )
    .await?;
    println!("Undid the last step in the sandbox. Your folder was not touched.");
    Ok(())
}

fn tier_name(t: UxTier) -> &'static str {
    match t.0 {
        1 => "beginner",
        2 => "daily dev",
        3 => "power orchestrator",
        _ => "control plane",
    }
}

pub async fn tier(client: &reqwest::Client, base: &str, level: Option<u8>) -> anyhow::Result<()> {
    let r: SettingsResponse = match level {
        None => send_json(client.get(format!("{base}/v1/settings"))).await?,
        Some(ux_tier) => {
            send_json(
                client
                    .post(format!("{base}/v1/settings"))
                    .json(&UpdateSettingsRequest { ux_tier }),
            )
            .await?
        }
    };
    println!(
        "Tier {} ({}). New `anvil ask` sessions use autonomy: {}.",
        r.ux_tier.0,
        tier_name(r.ux_tier),
        r.ux_tier.default_autonomy().as_str()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(kind: EventKind, sha: Option<&str>, payload: serde_json::Value) -> SessionEvent {
        SessionEvent {
            seq: 0,
            session_id: "s".into(),
            kind,
            payload,
            shadow_sha: sha.map(String::from),
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn rewind_walks_back_one_step_at_a_time() {
        use EventKind::*;
        let mut e = vec![
            ev(TurnComplete, Some("init"), json!({})),
            ev(TurnStart, Some("pre1"), json!({})),
            ev(TurnComplete, Some("post1"), json!({})),
            ev(TurnStart, Some("pre2"), json!({})),
            ev(TurnComplete, Some("post2"), json!({})),
        ];
        assert_eq!(rewind_target(&e).as_deref(), Some("pre2"));
        e.push(ev(Rewind, Some("new-a"), json!({ "restored_sha": "pre2" })));
        assert_eq!(rewind_target(&e).as_deref(), Some("pre1"));
        e.push(ev(Rewind, Some("new-b"), json!({ "restored_sha": "pre1" })));
        assert_eq!(rewind_target(&e), None);
        // A new turn after rewinding makes that turn the step to undo.
        e.push(ev(TurnStart, Some("pre3"), json!({})));
        e.push(ev(TurnComplete, Some("post3"), json!({})));
        assert_eq!(rewind_target(&e).as_deref(), Some("pre3"));
        assert_eq!(rewind_target(&e[..1]), None);
    }
}
