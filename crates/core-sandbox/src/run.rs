use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::policy::{SandboxError, SandboxPolicy};
use crate::tree::TreeGuard;
use crate::wrap::Backend;

#[derive(Debug)]
pub struct SandboxOutput {
    /// `None` when killed by timeout or signal.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

pub struct SandboxedCommand {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    clear_env: bool,
    cwd: Option<PathBuf>,
    policy: SandboxPolicy,
    backend: Option<Backend>,
}

impl SandboxedCommand {
    pub fn new(program: impl Into<String>, policy: SandboxPolicy) -> Self {
        Self {
            program: program.into(),
            args: vec![],
            env: vec![],
            clear_env: false,
            cwd: None,
            policy,
            backend: None,
        }
    }

    pub fn arg(mut self, a: impl Into<String>) -> Self {
        self.args.push(a.into());
        self
    }

    pub fn args<I: IntoIterator<Item = S>, S: Into<String>>(mut self, it: I) -> Self {
        self.args.extend(it.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }

    /// Starts the child from an empty environment: only the variables given to [`env`](Self::env)
    /// are set. The default stays "inherit the parent environment".
    pub fn clear_env(mut self) -> Self {
        self.clear_env = true;
        self
    }
    /// Working directory of the child (default: the policy's `worktree_root`). The caller keeps
    /// it inside the worktree; the policy still decides what is writable.
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }
    /// Overrides the platform default (e.g. `Backend::Wsl` for adapters with `windows_prefer_wsl`).
    pub fn backend(mut self, b: Backend) -> Self {
        self.backend = Some(b);
        self
    }

    fn launch(
        self,
        piped_stdin: bool,
    ) -> Result<(tokio::process::Child, TreeGuard, u64), SandboxError> {
        let backend = match self.backend {
            Some(b) => b,
            None => Backend::detect()?,
        };
        let (prog, args) = backend.wrap(&self.policy, &self.program, &self.args);
        let cwd: PathBuf = self
            .cwd
            .clone()
            .unwrap_or_else(|| self.policy.worktree_root.clone());
        let mut cmd = Command::new(prog);
        if self.clear_env {
            cmd.env_clear();
        }
        cmd.args(args)
            .current_dir(cwd)
            .envs(self.env)
            .stdin(if piped_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let child = cmd.spawn()?;
        #[cfg(unix)]
        let guard = TreeGuard::attach(child.id().unwrap_or_default())?;
        #[cfg(windows)]
        let guard =
            TreeGuard::attach(child.raw_handle().ok_or_else(|| {
                std::io::Error::other("child already exited before job assignment")
            })?)?;
        Ok((child, guard, self.policy.timeout_ms))
    }

    /// Starts a long-lived child with piped stdin/stdout/stderr (for stdio protocols).
    /// Dropping the returned value kills the whole process tree.
    pub fn spawn(self) -> Result<SandboxedChild, SandboxError> {
        let (child, guard, _) = self.launch(true)?;
        Ok(SandboxedChild { child, guard })
    }

    /// Runs to completion or until `timeout_ms`; the whole process tree is killed on timeout,
    /// and also if this future is dropped (cancel).
    pub async fn run(self) -> Result<SandboxOutput, SandboxError> {
        let (child, guard, timeout_ms) = self.launch(false)?;
        let wait =
            tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait_with_output()).await;
        match wait {
            Ok(out) => {
                let out = out?;
                guard.kill(); // reap stragglers that outlived the main process
                Ok(SandboxOutput {
                    code: out.status.code(),
                    stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                    timed_out: false,
                })
            }
            Err(_) => {
                guard.kill();
                Ok(SandboxOutput {
                    code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                    timed_out: true,
                })
            }
        }
    }
}

/// A spawned child whose whole process tree dies when this value is dropped.
pub struct SandboxedChild {
    pub child: tokio::process::Child,
    guard: TreeGuard,
}

impl SandboxedChild {
    pub fn kill_tree(&self) {
        self.guard.kill();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn shell(root: &Path, script: &str, timeout_ms: u64) -> SandboxedCommand {
        let mut policy = SandboxPolicy::new(root);
        policy.timeout_ms = timeout_ms;
        #[cfg(windows)]
        let c = SandboxedCommand::new("cmd", policy).args(["/C", script]);
        #[cfg(not(windows))]
        let c = SandboxedCommand::new("sh", policy).args(["-c", script]);
        c.backend(Backend::None)
    }

    /// Starts a process that writes `marker.txt` after ~3s unless its tree is killed.
    /// Returns the shell command to run it.
    #[cfg(windows)]
    fn tree_cmd(dir: &Path) -> &'static str {
        // A batch file avoids cmd's quote-stripping rules for `&` and `>`.
        std::fs::write(
            dir.join("tree.cmd"),
            "@ping -n 4 127.0.0.1 >nul\r\n@echo late> marker.txt\r\n",
        )
        .unwrap();
        "tree.cmd"
    }
    #[cfg(not(windows))]
    fn tree_cmd(_dir: &Path) -> &'static str {
        "sh -c 'sleep 3; touch marker.txt' & wait"
    }
    #[tokio::test]
    async fn captures_exit_code_and_output() {
        let dir = tempfile::tempdir().unwrap();
        let out = shell(dir.path(), "echo hi", 5_000).run().await.unwrap();
        assert_eq!(out.code, Some(0));
        assert!(out.stdout.contains("hi") && !out.timed_out);
    }

    #[tokio::test]
    async fn timeout_kills_whole_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let out = shell(dir.path(), tree_cmd(dir.path()), 500)
            .run()
            .await
            .unwrap();
        assert!(out.timed_out);
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(
            !dir.path().join("marker.txt").exists(),
            "grandchild survived timeout"
        );
    }

    #[tokio::test]
    async fn dropping_the_future_kills_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let fut = shell(dir.path(), tree_cmd(dir.path()), 60_000).run();
        // Cancel after the tree has started.
        let _ = tokio::time::timeout(Duration::from_millis(500), fut).await;
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(
            !dir.path().join("marker.txt").exists(),
            "grandchild survived cancel"
        );
    }
}
#[cfg(all(test, unix))]
mod env_tests {
    use super::*;

    async fn env_of(cmd: SandboxedCommand) -> String {
        let mut child = cmd.backend(Backend::None).spawn().unwrap();
        let mut out = String::new();
        tokio::io::AsyncReadExt::read_to_string(child.child.stdout.as_mut().unwrap(), &mut out)
            .await
            .unwrap();
        out
    }

    #[tokio::test]
    async fn clear_env_prints_only_the_given_variables_and_default_inherits() {
        let dir = tempfile::tempdir().unwrap();
        let mk = || SandboxedCommand::new("/usr/bin/env", SandboxPolicy::new(dir.path()));
        let cleared = env_of(mk().clear_env().env("ANVIL_A", "1").env("B", "2")).await;
        let mut lines: Vec<&str> = cleared.lines().collect();
        lines.sort();
        assert_eq!(lines, ["ANVIL_A=1", "B=2"]);
        assert!(env_of(mk().env("ANVIL_A", "1")).await.lines().count() > 1);
    }
    #[tokio::test]
    async fn cwd_overrides_the_worktree_root_as_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let cmd = SandboxedCommand::new("/bin/pwd", SandboxPolicy::new(dir.path())).cwd(&sub);
        let out = env_of(cmd).await;
        assert_eq!(
            std::fs::canonicalize(out.trim()).unwrap(),
            sub.canonicalize().unwrap()
        );
    }
}
