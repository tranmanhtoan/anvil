//! Health probe: runs each manifest's `[healthcheck]` command with a timeout.
use std::time::Duration;

use anvil_protocol::{AdapterHealth, AdapterManifest};
use tokio::process::Command;

pub async fn check_all(manifests: Vec<AdapterManifest>) -> Vec<AdapterHealth> {
    futures_util::future::join_all(manifests.iter().map(check_one)).await
}

pub async fn check_one(m: &AdapterManifest) -> AdapterHealth {
    let id = m.id.clone();
    let Some(hc) = m.healthcheck.as_ref().filter(|h| !h.command.is_empty()) else {
        // Built-in engines (mock, local) have nothing to probe.
        return AdapterHealth {
            id,
            installed: true,
            ok: true,
            detail: "no healthcheck configured".into(),
        };
    };
    let wsl = m.binary.as_ref().is_some_and(crate::use_wsl);
    let mut cmd = if wsl {
        let mut c = Command::new("wsl.exe");
        c.arg("-e").args(&hc.command);
        c
    } else {
        let mut c = Command::new(&hc.command[0]);
        c.args(&hc.command[1..]);
        c
    };
    cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(Duration::from_millis(hc.timeout_ms), cmd.output()).await {
        Err(_) => AdapterHealth {
            id,
            installed: true,
            ok: false,
            detail: format!("timed out after {}ms", hc.timeout_ms),
        },
        Ok(Err(e)) => {
            let hint = m
                .binary
                .as_ref()
                .and_then(|b| b.install_hint.clone())
                .unwrap_or_default();
            AdapterHealth {
                id,
                installed: false,
                ok: false,
                detail: format!("{e}. {hint}").trim().into(),
            }
        }
        Ok(Ok(o)) if o.status.success() => AdapterHealth {
            id,
            installed: true,
            ok: true,
            detail: String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .to_string(),
        },
        Ok(Ok(o)) => AdapterHealth {
            id,
            installed: true,
            ok: false,
            detail: format!(
                "exit {:?}: {}",
                o.status.code(),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
        },
    }
}
