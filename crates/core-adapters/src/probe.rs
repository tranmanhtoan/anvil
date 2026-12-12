//! Two-phase, read-only preflight scan.
//!
//! Phase 1 starts no subprocesses: PATH lookup, config-file existence checks and a parallel
//! `GET /v1/models` probe of well-known local LLM ports. Phase 2 runs each detected engine's
//! `[healthcheck]` (and, on Windows, checks WSL for `windows_prefer_wsl` engines).
//!
//! BYOS guardrail: config/auth files are only tested for existence, never opened.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anvil_protocol::{
    AdapterManifest, EngineProbe, EngineStatus, LocalLlmProbe, PreflightReport, ToolProbe,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LLM_TIMEOUT: Duration = Duration::from_millis(150);
const TOOLS: &[&str] = &["git", "gh"];

/// Default local LLM servers (all OpenAI-compatible `/v1/models`).
pub const LOCAL_LLM_PORTS: &[(&str, u16)] = &[
    ("ollama", 11434),
    ("lm-studio", 1234),
    ("jan", 1337),
    ("vllm-or-omlx", 8000),
    ("llama-cpp", 8080),
];

/// Config/auth locations per built-in adapter. `~/` is the user's home, `./` the project root.
// ponytail: hardcoded for the built-in adapters; move to a `[probe] config_paths` manifest
// section when community adapters need their own entries.
fn config_candidates(id: &str) -> &'static [&'static str] {
    match id {
        "claude-code" => &[
            "~/.claude.json",
            "~/.claude/settings.json",
            "./.mcp.json",
            "./CLAUDE.md",
        ],
        "codex" => &["~/.codex/config.toml", "./.codex"],
        "kiro" => &[
            "~/.kiro/settings/mcp.json",
            "./.kiro/settings/mcp.json",
            "./.kiro/steering",
        ],
        "antigravity" => &["~/.gemini/antigravity"],
        "rovo" => &["~/.rovodev"],
        _ => &[],
    }
}

/// Inputs to the scan. [`ScanEnv::from_os`] reads them from the real environment; tests build
/// one by hand.
#[derive(Debug, Clone, Default)]
pub struct ScanEnv {
    pub path_var: Option<OsString>,
    pub pathext: Option<OsString>,
    pub home: Option<PathBuf>,
    /// Project root for `./` config paths. `None` skips project-level checks.
    pub root: Option<PathBuf>,
    pub llm_ports: Vec<(String, u16)>,
}

impl ScanEnv {
    pub fn from_os(root: Option<PathBuf>) -> Self {
        Self {
            path_var: std::env::var_os("PATH"),
            pathext: std::env::var_os("PATHEXT"),
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from),
            root,
            llm_ports: LOCAL_LLM_PORTS
                .iter()
                .map(|(n, p)| (n.to_string(), *p))
                .collect(),
        }
    }
}

fn is_exec(p: &Path) -> bool {
    let Ok(meta) = p.metadata() else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// Filesystem-only `which`. On Windows a bare name only matches with a `PATHEXT` extension,
/// because extensionless npm shims are shell scripts `CreateProcess` cannot run.
pub fn which_in(cmd: &str, path_var: Option<&OsStr>, pathext: Option<&OsStr>) -> Option<PathBuf> {
    let as_path = Path::new(cmd);
    if as_path.components().count() > 1 {
        return is_exec(as_path).then(|| as_path.to_path_buf());
    }
    let names: Vec<String> = if cfg!(windows) && as_path.extension().is_none() {
        pathext
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_else(|| ".com;.exe;.bat;.cmd".into())
            .split(';')
            .filter(|e| !e.is_empty())
            .map(|e| format!("{cmd}{e}"))
            .collect()
    } else {
        vec![cmd.to_string()]
    };
    std::env::split_paths(path_var?)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| is_exec(p))
}

fn existing_configs(id: &str, env: &ScanEnv) -> Vec<String> {
    config_candidates(id)
        .iter()
        .filter_map(|c| {
            let (base, rest) = if let Some(rest) = c.strip_prefix("~/") {
                (env.home.as_ref()?, rest)
            } else {
                (env.root.as_ref()?, c.strip_prefix("./")?)
            };
            // Join per component so Windows paths use `\` throughout.
            Some(rest.split('/').fold(base.clone(), |p, part| p.join(part)))
        })
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

fn phase1_engine(m: &AdapterManifest, env: &ScanEnv) -> EngineProbe {
    let mut probe = EngineProbe {
        id: m.id.clone(),
        display_name: m.display_name.clone(),
        command: m.binary.as_ref().map(|b| b.command.clone()),
        binary_path: None,
        status: EngineStatus::Builtin,
        detail: "built into anvild".into(),
        config_files: existing_configs(&m.id, env),
    };
    let Some(bin) = &m.binary else { return probe };
    match which_in(
        &bin.command,
        env.path_var.as_deref(),
        env.pathext.as_deref(),
    ) {
        Some(p) => {
            probe.binary_path = Some(p.to_string_lossy().into_owned());
            probe.status = EngineStatus::Detected;
            probe.detail = "found on PATH".into();
        }
        None => {
            probe.status = EngineStatus::MissingBinary;
            probe.detail = if cfg!(windows) && bin.windows_prefer_wsl {
                "not on the Windows PATH; WSL is checked in phase 2".into()
            } else {
                bin.install_hint
                    .clone()
                    .unwrap_or_else(|| format!("`{}` not found on PATH", bin.command))
            };
        }
    }
    probe
}

/// Fetches `GET /v1/models` over a bare HTTP/1.0 request (no client dependency, no chunking).
async fn fetch_models(port: u16) -> Option<Vec<String>> {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .ok()?;
    s.write_all(b"GET /v1/models HTTP/1.0\r\nHost: 127.0.0.1\r\nAccept: application/json\r\n\r\n")
        .await
        .ok()?;
    let mut buf = Vec::new();
    s.take(1 << 20).read_to_end(&mut buf).await.ok()?;
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n")?;
    if !head.starts_with("HTTP/1.") || head.split_whitespace().nth(1) != Some("200") {
        return None;
    }
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    Some(
        v["data"]
            .as_array()?
            .iter()
            .filter_map(|m| m["id"].as_str().map(String::from))
            .collect(),
    )
}

pub async fn probe_llm(name: &str, port: u16) -> LocalLlmProbe {
    let models = tokio::time::timeout(LLM_TIMEOUT, fetch_models(port))
        .await
        .ok()
        .flatten();
    LocalLlmProbe {
        name: name.to_string(),
        base_url: format!("http://127.0.0.1:{port}"),
        reachable: models.is_some(),
        models: models.unwrap_or_default(),
    }
}

/// Phase 1: no subprocesses. Typically well under 200 ms.
pub async fn scan_phase1(manifests: &[AdapterManifest], env: &ScanEnv) -> PreflightReport {
    let start = Instant::now();
    let engines = manifests.iter().map(|m| phase1_engine(m, env)).collect();
    let tools = TOOLS
        .iter()
        .map(|t| ToolProbe {
            name: t.to_string(),
            path: which_in(t, env.path_var.as_deref(), env.pathext.as_deref())
                .map(|p| p.to_string_lossy().into_owned()),
        })
        .collect();
    let local_llms =
        futures_util::future::join_all(env.llm_ports.iter().map(|(n, p)| probe_llm(n, *p))).await;
    PreflightReport {
        phase: 1,
        elapsed_ms: start.elapsed().as_millis() as u64,
        engines,
        tools,
        local_llms,
    }
}

/// Phase 2: runs healthchecks for engines phase 1 found (plus WSL candidates on Windows).
pub async fn scan_phase2(
    manifests: &[AdapterManifest],
    mut report: PreflightReport,
) -> PreflightReport {
    let start = Instant::now();
    let targets: Vec<(usize, &AdapterManifest, bool)> = report
        .engines
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let m = manifests.iter().find(|m| m.id == e.id)?;
            let wsl = cfg!(windows) && m.binary.as_ref().is_some_and(|b| b.windows_prefer_wsl);
            let check = e.status == EngineStatus::Detected
                || (e.status == EngineStatus::MissingBinary && wsl);
            check.then_some((i, m, e.status == EngineStatus::MissingBinary))
        })
        .collect();
    let results =
        futures_util::future::join_all(targets.iter().map(|(_, m, _)| crate::health::check_one(m)))
            .await;
    for ((i, _, via_wsl), h) in targets.iter().zip(results) {
        let e = &mut report.engines[*i];
        e.status = match (h.ok, h.installed, via_wsl) {
            (true, _, true) => EngineStatus::WslAvailable,
            (true, _, false) => EngineStatus::Ready,
            // Not on the Windows PATH and the WSL check failed: the binary is missing,
            // whatever the reason wsl.exe gave.
            (false, _, true) => EngineStatus::MissingBinary,
            (false, false, false) => EngineStatus::MissingBinary,
            (false, true, false) => EngineStatus::Unhealthy,
        };
        e.detail = if *via_wsl && !h.ok {
            format!("not found on the Windows PATH or in WSL ({})", h.detail)
        } else {
            h.detail
        };
    }
    report.phase = 2;
    report.elapsed_ms += start.elapsed().as_millis() as u64;
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_exec(p: &Path) {
        std::fs::write(p, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn which_finds_executables_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([dir.path()]).unwrap();
        #[cfg(windows)]
        {
            make_exec(&dir.path().join("tool.cmd"));
            std::fs::write(dir.path().join("shim"), "#!/bin/sh").unwrap();
            let found = which_in("tool", Some(&path), Some(OsStr::new(".EXE;.CMD"))).unwrap();
            assert!(found.ends_with("tool.cmd"));
            assert!(which_in("shim", Some(&path), Some(OsStr::new(".EXE;.CMD"))).is_none());
        }
        #[cfg(unix)]
        {
            make_exec(&dir.path().join("tool"));
            std::fs::write(dir.path().join("plain"), "").unwrap();
            assert!(
                which_in("tool", Some(&path), None)
                    .unwrap()
                    .ends_with("tool")
            );
            assert!(which_in("plain", Some(&path), None).is_none());
        }
        assert!(which_in("absent", Some(&path), None).is_none());
        assert!(which_in("tool", None, None).is_none());
    }

    #[test]
    fn config_paths_expand_home_and_root_and_report_only_existing() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".codex")).unwrap();
        std::fs::write(home.path().join(".codex/config.toml"), "").unwrap();
        std::fs::create_dir_all(root.path().join(".codex")).unwrap();
        let env = ScanEnv {
            home: Some(home.path().into()),
            root: Some(root.path().into()),
            ..Default::default()
        };
        let found = existing_configs("codex", &env);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0],
            home.path()
                .join(".codex")
                .join("config.toml")
                .to_string_lossy()
        );
        let no_root = ScanEnv { root: None, ..env };
        assert_eq!(existing_configs("codex", &no_root).len(), 1);
        assert!(existing_configs("mock", &no_root).is_empty());
    }
}
