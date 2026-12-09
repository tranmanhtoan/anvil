use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("git command failed ({cmd}): {stderr}")]
    Git { cmd: String, stderr: String },
    #[error("repository path is not a git repository: {0}")]
    NotAGitRepo(PathBuf),
}

pub type WorktreeResult<T> = Result<T, WorktreeError>;

fn run_git(cwd: Option<&Path>, args: &[&str]) -> WorktreeResult<String> {
    let mut cmd = Command::new("git");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.args(args);
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Out-of-tree Shadow-Git repository providing millisecond bidirectional
/// checkpoints without touching the user's `.git` history or index.
#[derive(Debug, Clone)]
pub struct ShadowGit {
    shadow_dir: PathBuf,
    work_tree: PathBuf,
}

const SHADOW_EXCLUDES: &str = "\
.git/
node_modules/
target/
dist/
.venv/
__pycache__/
*.db-shm
*.db-wal
";

impl ShadowGit {
    pub fn init(shadow_dir: PathBuf, work_tree: PathBuf) -> WorktreeResult<Self> {
        fs::create_dir_all(&shadow_dir)?;
        let head = shadow_dir.join("HEAD");
        if !head.exists() {
            run_git(None, &["init", "--bare", shadow_dir.to_str().unwrap_or("")])?;
            let exclude_dir = shadow_dir.join("info");
            fs::create_dir_all(&exclude_dir)?;
            fs::write(exclude_dir.join("exclude"), SHADOW_EXCLUDES)?;
        }
        Ok(Self {
            shadow_dir,
            work_tree,
        })
    }

    fn shadow_git(&self, args: &[&str]) -> WorktreeResult<String> {
        let git_dir = self.shadow_dir.to_string_lossy().to_string();
        let wt = self.work_tree.to_string_lossy().to_string();
        let mut full = vec![
            "--git-dir",
            &git_dir,
            "--work-tree",
            &wt,
            "-c",
            "user.name=Anvil Shadow",
            "-c",
            "user.email=shadow@anvil.local",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ];
        full.extend_from_slice(args);
        run_git(None, &full)
    }

    /// Captures an immutable snapshot of the current worktree state.
    /// Always creates a commit (using `--allow-empty` if clean) so every turn boundary
    /// has a deterministic checkpoint SHA.
    pub fn snapshot(&self, message: &str) -> WorktreeResult<String> {
        self.shadow_git(&["add", "-A"])?;
        self.shadow_git(&["commit", "--allow-empty", "-m", message])?;
        self.shadow_git(&["rev-parse", "HEAD"])
    }

    /// Rewinds or rolls forward the worktree to an exact previous Shadow-Git SHA,
    /// cleaning untracked files introduced after that checkpoint, and records a new
    /// checkpoint commit so the rewind itself is non-destructive and reversible.
    pub fn restore(&self, target_sha: &str) -> WorktreeResult<String> {
        self.shadow_git(&["read-tree", "--reset", "-u", target_sha])?;
        self.shadow_git(&["clean", "-fd"])?;
        self.snapshot(&format!("restore:{target_sha}"))
    }

    /// Returns a unified diff between two shadow checkpoints (or from `from_sha` to `HEAD`).
    pub fn diff(&self, from_sha: &str, to_sha: Option<&str>) -> WorktreeResult<String> {
        match to_sha {
            Some(to) => self.shadow_git(&["diff", from_sha, to]),
            None => self.shadow_git(&["diff", from_sha, "HEAD"]),
        }
    }

    /// Lists changed file paths between two shadow checkpoints.
    pub fn changed_files(&self, from_sha: &str, to_sha: Option<&str>) -> WorktreeResult<Vec<String>> {
        let out = match to_sha {
            Some(to) => self.shadow_git(&["diff", "--name-only", from_sha, to])?,
            None => self.shadow_git(&["diff", "--name-only", from_sha, "HEAD"])?,
        };
        Ok(out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect())
    }

    pub fn work_tree(&self) -> &Path {
        &self.work_tree
    }

    pub fn shadow_dir(&self) -> &Path {
        &self.shadow_dir
    }
}

#[derive(Debug, Clone)]
pub struct LeaseWorktree {
    pub id: String,
    pub path: PathBuf,
    pub branch: String,
    pub shadow: ShadowGit,
    pub initial_sha: String,
}

/// Manages isolated out-of-tree Git worktrees and their paired Shadow-Git stores.
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    data_root: PathBuf,
}

impl WorktreeManager {
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self {
            data_root: data_root.into(),
        }
    }

    /// Creates a fresh isolated git worktree + paired Shadow-Git checkpoint store
    /// outside the user's repository (`<data_root>/worktrees/<id>`).
    pub fn allocate(&self, repo_root: &Path, base_ref: Option<&str>) -> WorktreeResult<LeaseWorktree> {
        let check = run_git(Some(repo_root), &["rev-parse", "--is-inside-work-tree"]);
        if check.is_err() {
            return Err(WorktreeError::NotAGitRepo(repo_root.to_path_buf()));
        }

        let id = format!("wt-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let worktrees_dir = self.data_root.join("worktrees");
        let shadows_dir = self.data_root.join("shadows");
        fs::create_dir_all(&worktrees_dir)?;
        fs::create_dir_all(&shadows_dir)?;

        let wt_path = worktrees_dir.join(&id);
        let branch = format!("anvil/{id}");
        let start_point = base_ref.unwrap_or("HEAD");

        run_git(
            Some(repo_root),
            &[
                "worktree",
                "add",
                "-b",
                &branch,
                wt_path.to_str().unwrap_or(""),
                start_point,
            ],
        )?;

        let shadow_dir = shadows_dir.join(format!("{id}.git"));
        let shadow = ShadowGit::init(shadow_dir, wt_path.clone())?;
        let initial_sha = shadow.snapshot("init")?;

        Ok(LeaseWorktree {
            id,
            path: wt_path,
            branch,
            shadow,
            initial_sha,
        })
    }

    /// Opens the Shadow-Git store for an existing worktree ID & path.
    pub fn open_shadow(&self, worktree_id: &str, worktree_path: PathBuf) -> WorktreeResult<ShadowGit> {
        let shadow_dir = self.data_root.join("shadows").join(format!("{worktree_id}.git"));
        ShadowGit::init(shadow_dir, worktree_path)
    }

    /// Forks an existing worktree at a given Shadow-Git checkpoint SHA into a brand-new
    /// sibling worktree (used for cross-engine `/fork` and Best-of-N attempts).
    pub fn fork_from_shadow(
        &self,
        repo_root: &Path,
        source_shadow: &ShadowGit,
        source_sha: &str,
    ) -> WorktreeResult<LeaseWorktree> {
        let lease = self.allocate(repo_root, None)?;
        let temp_index = lease.shadow.shadow_dir().join("fork-temp.index");
        let mut cmd = Command::new("git");
        cmd.env("GIT_INDEX_FILE", &temp_index).args([
            "--git-dir",
            source_shadow.shadow_dir().to_str().unwrap_or(""),
            "--work-tree",
            lease.path.to_str().unwrap_or(""),
            "-c",
            "core.autocrlf=false",
            "read-tree",
            "--reset",
            "-u",
            source_sha,
        ]);
        let output = cmd.output()?;
        let _ = fs::remove_file(&temp_index);
        if !output.status.success() {
            return Err(WorktreeError::Git {
                cmd: format!("git read-tree --reset -u {source_sha}"),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }
        let forked_sha = lease.shadow.snapshot(&format!("fork:{source_sha}"))?;
        Ok(LeaseWorktree {
            initial_sha: forked_sha,
            ..lease
        })
    }

    pub fn remove(&self, repo_root: &Path, worktree_path: &Path) -> WorktreeResult<()> {
        let _ = run_git(
            Some(repo_root),
            &["worktree", "remove", "--force", worktree_path.to_str().unwrap_or("")],
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_sample_repo(dir: &Path) {
        run_git(Some(dir), &["init", "-b", "main"]).expect("git init");
        run_git(Some(dir), &["config", "user.name", "Test"]).unwrap();
        run_git(Some(dir), &["config", "user.email", "test@example.com"]).unwrap();
        run_git(Some(dir), &["config", "core.autocrlf", "false"]).unwrap();
        fs::write(dir.join("hello.txt"), "v1\n").unwrap();
        run_git(Some(dir), &["add", "."]).unwrap();
        run_git(Some(dir), &["commit", "-m", "initial"]).unwrap();
    }

    #[test]
    fn shadow_git_snapshots_rewinds_and_forks_without_touching_user_git() {
        let repo_dir = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        init_sample_repo(repo_dir.path());

        let mgr = WorktreeManager::new(data_dir.path());
        let lease = mgr.allocate(repo_dir.path(), Some("main")).expect("allocate");

        // Mutate worktree and snapshot turn 1
        fs::write(lease.path.join("hello.txt"), "v2\n").unwrap();
        fs::write(lease.path.join("extra.txt"), "new file\n").unwrap();
        let sha_t1 = lease.shadow.snapshot("turn-1").expect("snapshot t1");

        let changed = lease.shadow.changed_files(&lease.initial_sha, Some(&sha_t1)).unwrap();
        assert!(changed.contains(&"hello.txt".to_string()));
        assert!(changed.contains(&"extra.txt".to_string()));

        // Rewind to initial_sha -> v1 restored and extra.txt cleaned
        let sha_restored = lease.shadow.restore(&lease.initial_sha).expect("restore");
        assert_eq!(fs::read_to_string(lease.path.join("hello.txt")).unwrap(), "v1\n");
        assert!(!lease.path.join("extra.txt").exists());
        assert_ne!(sha_restored, sha_t1);

        // Roll forward back to turn 1!
        lease.shadow.restore(&sha_t1).expect("roll forward");
        assert_eq!(fs::read_to_string(lease.path.join("hello.txt")).unwrap(), "v2\n");
        assert!(lease.path.join("extra.txt").exists());

        // Fork from turn 1 into a sibling worktree
        let forked = mgr
            .fork_from_shadow(repo_dir.path(), &lease.shadow, &sha_t1)
            .expect("fork");
        assert_eq!(fs::read_to_string(forked.path.join("hello.txt")).unwrap(), "v2\n");
        assert_eq!(
            fs::read_to_string(forked.path.join("extra.txt")).unwrap(),
            "new file\n"
        );

        // User's main repo remained untouched!
        assert_eq!(fs::read_to_string(repo_dir.path().join("hello.txt")).unwrap(), "v1\n");
        assert!(!repo_dir.path().join("extra.txt").exists());
    }
}
