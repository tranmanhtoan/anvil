//! Escape-hatch terminal: `GET /v1/sessions/{id}/terminal` upgrades to a WebSocket that is
//! wired to a login shell on a PTY, started in the session's worktree.
//!
//! This is for the human only. Agents are never driven through a PTY (see AGENTS.md rule 4),
//! and the shell is not sandboxed: it is the user's own shell, scoped to the worktree by its
//! start directory, not by confinement.
//!
//! Protocol: input is sent as binary frames (raw bytes for the shell), output comes back as
//! binary frames. Text frames carry JSON control messages: `{"type":"resize","cols":80,"rows":24}`.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use anvil_protocol::SessionStatus;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, header};
use axum::response::Response;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use tokio::sync::mpsc;

use crate::{ApiError, AppState};

fn default_shell() -> String {
    if cfg!(windows) {
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into())
    } else {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
    }
}

/// Browsers always send `Origin` on a WebSocket handshake; a page from another origin must not
/// reach a shell even if it somehow had the token. Non-browser clients send none.
fn origin_allowed(headers: &HeaderMap, allowed: &[String]) -> bool {
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(origin) => allowed.iter().any(|a| a == origin),
    }
}

pub(crate) async fn terminal(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    if !origin_allowed(&headers, &state.cors_origins) {
        return Err(ApiError::Forbidden("this request comes from a web page origin Anvil does not trust; open the terminal from the Anvil app or http://127.0.0.1".into()));
    }
    let session = state.store.get_session(&id)?;
    if session.status == SessionStatus::Done {
        return Err(ApiError::Conflict(
            "session was applied; its worktree no longer exists".into(),
        ));
    }
    let shell = state.terminal_shell.clone().unwrap_or_else(default_shell);
    let cwd = session.worktree_path;
    Ok(ws.on_upgrade(move |socket| async move {
        if let Err(e) = bridge(socket, shell, cwd).await {
            tracing::warn!(error = %e, "terminal closed with an error");
        }
    }))
}

async fn bridge(mut socket: WebSocket, shell: String, cwd: String) -> anyhow::Result<()> {
    let pair = native_pty_system().openpty(PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut cmd = CommandBuilder::new(shell);
    cmd.cwd(cwd);
    cmd.env("TERM", "xterm-256color");
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let mut killer = child.clone_killer();
    let master = Arc::new(Mutex::new(pair.master));
    let mut reader = master.lock().expect("pty master").try_clone_reader()?;
    let mut writer = master.lock().expect("pty master").take_writer()?;

    // The PTY API is blocking: read on a thread and forward chunks to the async side.
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    loop {
        tokio::select! {
            out = out_rx.recv() => match out {
                Some(bytes) => {
                    if socket.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                None => break, // the shell exited
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Binary(data))) => {
                    if writer.write_all(&data).and_then(|()| writer.flush()).is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                        if v["type"] == "resize" {
                            let dim = |k: &str| v[k].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0);
                            if let (Some(cols), Some(rows)) = (dim("cols"), dim("rows")) {
                                let size = PtySize { rows, cols, pixel_width: 0, pixel_height: 0 };
                                let _ = master.lock().expect("pty master").resize(size);
                            }
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = killer.kill();
    let _ = child.wait();
    let _ = socket.send(Message::Close(None)).await;
    Ok(())
}
