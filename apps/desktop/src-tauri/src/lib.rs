//! Tauri shell for the Anvil web UI.
//!
//! On start it attaches to a running `anvild` or starts one, and the UI asks for the daemon
//! URL and bearer token through the `daemon_info` command. A daemon started here is stopped
//! when the app exits; one that was already running is left alone.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{Manager, RunEvent};

const BIND: &str = "127.0.0.1:7700";

#[derive(Default)]
struct Daemon {
    /// Set only when this app started the daemon.
    child: Mutex<Option<Child>>,
}

#[derive(Serialize)]
struct DaemonInfo {
    base_url: String,
    token: String,
}

/// The PATH of the user's login shell. An app opened from the Dock or Spotlight does not get
/// it, which hides tools installed by npm, nvm, Homebrew or the vendors' installers. Returns
/// `None` when the shell does not answer in time (slow rc files) or is not usable.
fn login_shell_path() -> Option<String> {
    const MARK: &str = "__ANVIL_PATH__";
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = Command::new(shell)
            .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(Duration::from_secs(5)).ok()?.ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    // rc files may print banners: only what sits between the markers is the PATH.
    let inner = text.split(MARK).nth(1)?.trim().to_string();
    (!inner.is_empty()).then_some(inner)
}

fn data_dir() -> PathBuf {
    std::env::var_os("ANVIL_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(anvil_protocol::default_data_dir)
}

/// `GET /v1/health` over a plain socket: no HTTP client needed for one request.
fn healthy() -> bool {
    let addr: SocketAddr = BIND.parse().expect("static address");
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let req = format!("GET /v1/health HTTP/1.1\r\nHost: {BIND}\r\nConnection: close\r\n\r\n");
    let mut buf = String::new();
    s.write_all(req.as_bytes()).is_ok()
        && s.read_to_string(&mut buf).is_ok()
        && buf.starts_with("HTTP/1.1 200")
}

/// `anvild` next to this executable (bundled install), else on PATH.
fn anvild_path() -> PathBuf {
    let name = if cfg!(windows) {
        "anvild.exe"
    } else {
        "anvild"
    };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(name)))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

fn ensure_daemon(state: &Daemon) -> Result<(), String> {
    if healthy() {
        return Ok(());
    }
    let mut slot = state.child.lock().map_err(|e| e.to_string())?;
    if slot.is_none() {
        let mut cmd = Command::new(anvild_path());
        cmd.args(["--bind", BIND, "--data-dir"]).arg(data_dir());
        let current = login_shell_path()
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os("PATH"));
        let home = std::env::var_os("HOME").map(PathBuf::from);
        cmd.env(
            "PATH",
            anvil_protocol::augmented_path(current.as_deref(), home.as_deref()),
        );
        // `pnpm tauri dev` loads the UI from the Vite dev server, so the page's origin is
        // http://localhost:5173, not tauri://localhost. Only debug builds allow it.
        if cfg!(debug_assertions) {
            cmd.args(["--cors-origin", "http://localhost:5173"]);
        }
        let child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                format!("cannot start anvild ({e}). Install it next to the app or put it on PATH.")
            })?;
        *slot = Some(child);
    }
    drop(slot);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if healthy() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err("anvild did not become healthy within 10 seconds".into())
}

#[tauri::command]
fn daemon_info(state: tauri::State<'_, Daemon>) -> Result<DaemonInfo, String> {
    ensure_daemon(&state)?;
    let token_file = data_dir().join("daemon.token");
    let token = std::fs::read_to_string(&token_file)
        .map_err(|e| format!("cannot read {}: {e}", token_file.display()))?;
    Ok(DaemonInfo {
        base_url: format!("http://{BIND}"),
        token: token.trim().to_string(),
    })
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .manage(Daemon::default())
        .invoke_handler(tauri::generate_handler![daemon_info])
        .build(tauri::generate_context!())
        .expect("error while building the Anvil desktop shell")
        .run(|app, event| {
            if let RunEvent::Exit = event
                && let Some(mut child) = app
                    .state::<Daemon>()
                    .child
                    .lock()
                    .ok()
                    .and_then(|mut c| c.take())
            {
                let _ = child.kill();
                let _ = child.wait();
            }
        });
}
