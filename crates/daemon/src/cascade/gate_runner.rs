//! Runs a gate's steps in the sandbox (design section 5). Every process starts through
//! `SandboxedCommand`; a host without a confining backend yields `error`, never an unsandboxed run.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_context::{TrimOptions, trim_output};
use anvil_protocol::{
    FailingTrace, GateConfig, GateOutcome, GateResult, GateStep, StepResult, StepStatus,
};
use anvil_sandbox::{Backend, SandboxPolicy, SandboxedCommand};
use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Semaphore;

use super::cancel::Cancel;
use super::gate_cfg::timeout_of;
use super::gate_env::{Bounded, DepLinks, cargo_writable, gate_env, program_exists};

/// What one gate run needs besides the config.
pub struct GateJob<'a> {
    pub cfg: &'a GateConfig,
    pub worktree: &'a Path,
    pub project_id: &'a str,
    /// The user's project root: source of the `node_modules` and `.venv` links.
    pub project_root: &'a Path,
    /// Unique per run; names the temporary cache directory.
    pub label: &'a str,
}

#[async_trait]
pub trait GateRunner: Send + Sync {
    /// `Err(reason)` when this host cannot run gates safely.
    fn runnable(&self) -> Result<(), String>;
    async fn run(&self, job: &GateJob<'_>, cancel: &Cancel) -> GateResult;
}

type EnvReader = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct ProcessGateRunner {
    data_dir: PathBuf,
    sem: Arc<Semaphore>,
    backend: Option<Result<Backend, String>>,
    env: EnvReader,
}

/// Concurrent gate processes across the daemon (REQ-P2B-2.6).
const MAX_GATES: usize = 2;

impl ProcessGateRunner {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            sem: Arc::new(Semaphore::new(MAX_GATES)),
            backend: None,
            env: Arc::new(|k| std::env::var(k).ok()),
        }
    }

    /// Test seams: a fixed backend result, a smaller semaphore, a fake daemon environment.
    #[cfg(test)]
    pub fn with(
        mut self,
        backend: Result<Backend, String>,
        permits: usize,
        env: EnvReader,
    ) -> Self {
        self.backend = Some(backend);
        self.sem = Arc::new(Semaphore::new(permits));
        self.env = env;
        self
    }

    fn backend(&self) -> Result<Backend, String> {
        match &self.backend {
            Some(b) => b.clone(),
            None => Backend::detect().map_err(|e| e.to_string()),
        }
    }

    fn confined(&self) -> Result<Backend, String> {
        match self.backend()? {
            b @ (Backend::Seatbelt | Backend::Bwrap) => Ok(b),
            _ => Err("this platform has no confining sandbox backend, so gates cannot run".into()),
        }
    }
}

pub(super) struct Exec {
    pub status: StepStatus,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub output: String,
    pub error: Option<String>,
    pub ms: u64,
}

impl Exec {
    fn error(msg: impl Into<String>) -> Self {
        Self {
            status: StepStatus::Error,
            exit_code: None,
            timed_out: false,
            cancelled: false,
            output: String::new(),
            error: Some(msg.into()),
            ms: 0,
        }
    }
}

fn reader<R: AsyncRead + Unpin + Send + 'static>(
    mut r: R,
    buf: Arc<Mutex<Bounded>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut chunk = [0u8; 8192];
        loop {
            match r.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.lock().unwrap().push(&chunk[..n]),
            }
        }
    })
}

/// The one place a failing step becomes a [`FailingTrace`] (the packet work swaps the body for
/// `core-context::trace`).
fn build_trace(step: &GateStep, ex: &Exec) -> FailingTrace {
    let opts = TrimOptions {
        max_lines: 120,
        max_line_chars: 300,
    };
    FailingTrace {
        step: step.name.clone(),
        kind: step.kind,
        argv: step.argv.clone(),
        exit_code: ex.exit_code,
        timed_out: ex.timed_out,
        first_error_lines: vec![],
        output: trim_output(&ex.output, &opts).text,
    }
}

impl ProcessGateRunner {
    /// Runs one step. `worktree` is canonical; `writable` entries are canonical too.
    pub(super) async fn exec(
        &self,
        backend: Backend,
        step: &GateStep,
        worktree: &Path,
        env: &[(String, String)],
        writable: &[PathBuf],
        cancel: &Cancel,
    ) -> Exec {
        let cwd = worktree.join(step.cwd.as_deref().unwrap_or("."));
        let cwd = match cwd.canonicalize() {
            Ok(c) if c.starts_with(worktree) && c.is_dir() => c,
            _ => {
                return Exec::error(format!(
                    "cwd {:?} is not a directory inside the worktree",
                    step.cwd
                ));
            }
        };
        let path = env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.as_str());
        if !program_exists(&step.argv[0], path, &cwd) {
            return Exec::error(format!("program not found: {}", step.argv[0]));
        }
        let secs = timeout_of(step);
        let mut policy = SandboxPolicy::new(worktree);
        policy.allow_network = false;
        policy.writable_paths = writable.to_vec();
        policy.timeout_ms = u64::from(secs) * 1000;
        let mut cmd = SandboxedCommand::new(&step.argv[0], policy)
            .args(&step.argv[1..])
            .backend(backend)
            .clear_env()
            .cwd(&cwd);
        for (k, v) in env {
            cmd = cmd.env(k, v);
        }
        let started = Instant::now();
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return Exec::error(e.to_string()),
        };
        drop(child.child.stdin.take());
        let buf = Arc::new(Mutex::new(Bounded::default()));
        let readers: Vec<_> = [
            child.child.stdout.take().map(|s| reader(s, buf.clone())),
            child.child.stderr.take().map(|s| reader(s, buf.clone())),
        ]
        .into_iter()
        .flatten()
        .collect();
        let (mut timed_out, mut cancelled, mut code) = (false, false, None);
        tokio::select! {
            r = child.child.wait() => code = r.ok().and_then(|s| s.code()),
            _ = tokio::time::sleep(Duration::from_secs(u64::from(secs))) => timed_out = true,
            _ = cancel.cancelled() => cancelled = true,
        }
        child.kill_tree();
        if timed_out || cancelled {
            let _ = tokio::time::timeout(Duration::from_secs(2), child.child.wait()).await;
        }
        let aborts: Vec<_> = readers.iter().map(|h| h.abort_handle()).collect();
        if tokio::time::timeout(Duration::from_secs(2), async {
            for h in readers {
                let _ = h.await;
            }
        })
        .await
        .is_err()
        {
            aborts.iter().for_each(|a| a.abort());
        }
        let output = std::mem::take(&mut *buf.lock().unwrap()).into_text();
        let passed = code == Some(0) && !timed_out && !cancelled;
        Exec {
            status: if passed {
                StepStatus::Passed
            } else {
                StepStatus::Failed
            },
            exit_code: code,
            timed_out,
            cancelled,
            output,
            error: None,
            ms: started.elapsed().as_millis() as u64,
        }
    }
}

/// Removes the per-run cache directory when the run ends.
struct CacheDir(PathBuf);

impl Drop for CacheDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn error_result(msg: String, cfg: &GateConfig, ms: u64) -> GateResult {
    GateResult {
        result: GateOutcome::Error,
        failed_step: None,
        exit_code: None,
        timed_out: false,
        duration_ms: ms,
        steps: cfg
            .steps
            .iter()
            .map(|s| step_result(s, StepStatus::Skipped, None))
            .collect(),
        trace: None,
        error: Some(msg),
    }
}

fn step_result(s: &GateStep, status: StepStatus, ex: Option<&Exec>) -> StepResult {
    StepResult {
        name: s.name.clone(),
        kind: s.kind,
        status,
        exit_code: ex.and_then(|e| e.exit_code),
        timed_out: ex.is_some_and(|e| e.timed_out),
        duration_ms: ex.map_or(0, |e| e.ms),
    }
}

#[async_trait]
impl GateRunner for ProcessGateRunner {
    fn runnable(&self) -> Result<(), String> {
        self.confined().map(|_| ())
    }

    async fn run(&self, job: &GateJob<'_>, cancel: &Cancel) -> GateResult {
        let started = Instant::now();
        let cfg = job.cfg;
        let backend = match self.confined() {
            Ok(b) => b,
            Err(e) => return error_result(format!("gate_unavailable: {e}"), cfg, 0),
        };
        let permit = tokio::select! {
            p = self.sem.clone().acquire_owned() => p.ok(),
            _ = cancel.cancelled() => None,
        };
        if permit.is_none() {
            return error_result("cancelled".into(), cfg, 0);
        }
        let Ok(worktree) = job.worktree.canonicalize() else {
            return error_result("worktree is missing".into(), cfg, 0);
        };
        let cache = CacheDir(std::env::temp_dir().join(format!("anvil-gate-{}", job.label)));
        let target = self.data_dir.join("gate-target").join(job.project_id);
        if let Err(e) = std::fs::create_dir_all(cache.0.join("tmp"))
            .and_then(|_| std::fs::create_dir_all(&target))
        {
            return error_result(format!("cannot prepare gate directories: {e}"), cfg, 0);
        }
        let _links = DepLinks::new(job.project_root, &worktree);
        let mut writable = vec![cache.0.clone(), target.clone()];
        writable.extend(cargo_writable(&*self.env));
        let writable: Vec<PathBuf> = writable
            .into_iter()
            .map(|p| p.canonicalize().unwrap_or(p))
            .collect();
        let env = gate_env(&*self.env, &cache.0, &target);

        let (mut steps, mut first_fail, mut error, mut stop) = (vec![], None, None, false);
        for s in &cfg.steps {
            if stop {
                steps.push(step_result(s, StepStatus::Skipped, None));
                continue;
            }
            let ex = self
                .exec(backend, s, &worktree, &env, &writable, cancel)
                .await;
            steps.push(step_result(s, ex.status, Some(&ex)));
            if ex.cancelled {
                error = Some("cancelled".to_string());
                stop = true;
            } else if ex.status == StepStatus::Error {
                error = ex.error.clone();
                stop = true;
            } else if ex.status == StepStatus::Failed {
                stop = cfg.fail_fast;
                if first_fail.is_none() {
                    first_fail = Some((s, ex));
                }
            }
        }
        let ms = started.elapsed().as_millis() as u64;
        let mut res = GateResult {
            result: GateOutcome::Passed,
            failed_step: None,
            exit_code: None,
            timed_out: false,
            duration_ms: ms,
            steps,
            trace: None,
            error: None,
        };
        if let Some(e) = error {
            res.result = GateOutcome::Error;
            res.error = Some(e);
        } else if let Some((s, ex)) = first_fail {
            res.result = GateOutcome::Failed;
            res.failed_step = Some(s.name.clone());
            res.exit_code = ex.exit_code;
            res.timed_out = ex.timed_out;
            res.trace = Some(build_trace(s, &ex));
        }
        res
    }
}
