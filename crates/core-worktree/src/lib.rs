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
    #[error("{0} has uncommitted changes to tracked files; commit or stash them first")]
    DirtyRoot(PathBuf),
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

/// Like `run_git` but returns stdout untouched (patches need their trailing newline).
fn git_raw(cwd: &Path, args: &[&str]) -> WorktreeResult<Vec<u8>> {
    let output = Command::new("git").current_dir(cwd).args(args).output()?;
    if !output.status.success() {
        return Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(output.stdout)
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
# no trailing slash: a gate links node_modules and .venv as symlinks, which `dir/` would not match
node_modules
target/
dist/
.venv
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

    /// Content of `path` at checkpoint `sha`; `None` when the path (or the sha) does not exist there.
    pub fn show_file(&self, sha: &str, path: &str) -> Option<Vec<u8>> {
        let git_dir = self.shadow_dir.to_string_lossy().to_string();
        let spec = format!("{sha}:{path}");
        git_raw(
            &self.work_tree,
            &["--git-dir", &git_dir, "cat-file", "blob", &spec],
        )
        .ok()
    }
    /// Unified diff of one path between two checkpoints (empty when it did not change).
    pub fn diff_path(&self, from_sha: &str, to_sha: &str, path: &str) -> WorktreeResult<String> {
        let git_dir = self.shadow_dir.to_string_lossy().to_string();
        let out = git_raw(
            &self.work_tree,
            &[
                "--git-dir",
                &git_dir,
                "-c",
                "core.autocrlf=false",
                "diff",
                from_sha,
                to_sha,
                "--",
                path,
            ],
        )?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
    /// Lists changed file paths between two shadow checkpoints.
    pub fn changed_files(
        &self,
        from_sha: &str,
        to_sha: Option<&str>,
    ) -> WorktreeResult<Vec<String>> {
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
    pub fn allocate(
        &self,
        repo_root: &Path,
        base_ref: Option<&str>,
    ) -> WorktreeResult<LeaseWorktree> {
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
    pub fn open_shadow(
        &self,
        worktree_id: &str,
        worktree_path: PathBuf,
    ) -> WorktreeResult<ShadowGit> {
        let shadow_dir = self
            .data_root
            .join("shadows")
            .join(format!("{worktree_id}.git"));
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

    /// Removes the worktree, its `anvil/<id>` branch in the user's repo, and its Shadow-Git
    /// store. Best effort: missing pieces are ignored.
    pub fn remove(&self, repo_root: &Path, worktree_path: &Path) -> WorktreeResult<()> {
        let branch = run_git(Some(worktree_path), &["rev-parse", "--abbrev-ref", "HEAD"]).ok();
        // The repo that really owns this worktree wins over the caller's idea of it: a
        // project may have been pointed at another folder since the session started.
        let owner = run_git(
            Some(worktree_path),
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .ok()
        .map(PathBuf::from)
        .and_then(|g| g.parent().map(Path::to_path_buf));
        let repo_root = owner.as_deref().unwrap_or(repo_root);
        let _ = run_git(
            Some(repo_root),
            &[
                "worktree",
                "remove",
                "--force",
                worktree_path.to_str().unwrap_or(""),
            ],
        );
        if let Some(b) = branch.filter(|b| b.starts_with("anvil/")) {
            let _ = run_git(Some(repo_root), &["branch", "-D", &b]);
        }
        if let Some(id) = worktree_path.file_name().and_then(|n| n.to_str()) {
            let _ = fs::remove_dir_all(self.data_root.join("shadows").join(format!("{id}.git")));
        }
        Ok(())
    }

    /// Changes in the worktree since it forked from the user's HEAD, as a binary patch, plus
    /// the changed file list. Includes untracked files via `git add -N` (intent-to-add), which
    /// writes no blobs into the object store the worktree shares with the user's repo.
    pub fn export_patch(
        &self,
        repo_root: &Path,
        worktree_path: &Path,
    ) -> WorktreeResult<(Vec<u8>, Vec<String>)> {
        let user_head = run_git(Some(repo_root), &["rev-parse", "HEAD"])?;
        let base = run_git(Some(worktree_path), &["merge-base", "HEAD", &user_head])?;
        run_git(Some(worktree_path), &["add", "--intent-to-add", "."])?;
        let patch = git_raw(
            worktree_path,
            &[
                "-c",
                "core.quotepath=false",
                "diff",
                "--binary",
                "--no-color",
                &base,
            ],
        )?;
        let files = run_git(
            Some(worktree_path),
            &["-c", "core.quotepath=false", "diff", "--name-only", &base],
        )?
        .lines()
        .map(str::to_string)
        .collect();
        Ok((patch, files))
    }

    /// Applies a patch to the user's working tree only (no index update, no commit).
    /// Refuses when tracked files have uncommitted changes. `git apply` is all-or-nothing,
    /// so a patch that does not apply cleanly changes nothing.
    // Verified on Windows with `core.autocrlf=true` (CRLF checkout, LF patch). Repos with
    // unusual `.gitattributes` eol rules are untested; add `--3way` if they reject patches.
    pub fn apply_to_root(&self, repo_root: &Path, patch: &[u8]) -> WorktreeResult<()> {
        let dirty = run_git(
            Some(repo_root),
            &["status", "--porcelain", "--untracked-files=no"],
        )?;
        if !dirty.is_empty() {
            return Err(WorktreeError::DirtyRoot(repo_root.to_path_buf()));
        }
        fs::create_dir_all(&self.data_root)?;
        let file = self
            .data_root
            .join(format!("apply-{}.patch", Uuid::new_v4().simple()));
        fs::write(&file, patch)?;
        let res = run_git(
            Some(repo_root),
            &[
                "apply",
                "--binary",
                "--whitespace=nowarn",
                file.to_str().unwrap_or(""),
            ],
        );
        let _ = fs::remove_file(&file);
        res.map(|_| ())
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

    #[cfg(unix)]
    #[test]
    fn dependency_symlinks_stay_out_of_shadow_snapshots() {
        let (repo_dir, data_dir, deps) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        init_sample_repo(repo_dir.path());
        let lease = WorktreeManager::new(data_dir.path())
            .allocate(repo_dir.path(), Some("main"))
            .unwrap();
        fs::write(deps.path().join("dep.js"), "x").unwrap();
        for n in ["node_modules", ".venv"] {
            std::os::unix::fs::symlink(deps.path(), lease.path.join(n)).unwrap();
        }
        let sha = lease.shadow.snapshot("with links").unwrap();
        let changed = lease
            .shadow
            .changed_files(&lease.initial_sha, Some(&sha))
            .unwrap();
        assert!(changed.is_empty(), "{changed:?}");
    }

    #[test]
    fn show_file_and_diff_path_read_checkpoints() {
        let repo_dir = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        init_sample_repo(repo_dir.path());
        let mgr = WorktreeManager::new(data_dir.path());
        let lease = mgr.allocate(repo_dir.path(), Some("main")).unwrap();
        fs::write(lease.path.join("hello.txt"), "v2\n").unwrap();
        fs::write(lease.path.join("extra.txt"), "new\n").unwrap();
        let sha = lease.shadow.snapshot("t1").unwrap();
        let sh = &lease.shadow;
        assert_eq!(
            sh.show_file(&lease.initial_sha, "hello.txt").unwrap(),
            b"v1\n"
        );
        assert_eq!(sh.show_file(&sha, "hello.txt").unwrap(), b"v2\n");
        assert_eq!(sh.show_file(&lease.initial_sha, "extra.txt"), None);
        assert_eq!(sh.show_file(&sha, "missing.txt"), None);
        let d = sh.diff_path(&lease.initial_sha, &sha, "hello.txt").unwrap();
        assert!(d.contains("-v1") && d.contains("+v2") && !d.contains("extra.txt"));
        assert!(
            sh.diff_path(&lease.initial_sha, &sha, "nothing.txt")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn shadow_git_snapshots_rewinds_and_forks_without_touching_user_git() {
        let repo_dir = tempfile::tempdir().unwrap();
        let data_dir = tempfile::tempdir().unwrap();
        init_sample_repo(repo_dir.path());

        let mgr = WorktreeManager::new(data_dir.path());
        let lease = mgr
            .allocate(repo_dir.path(), Some("main"))
            .expect("allocate");

        // Mutate worktree and snapshot turn 1
        fs::write(lease.path.join("hello.txt"), "v2\n").unwrap();
        fs::write(lease.path.join("extra.txt"), "new file\n").unwrap();
        let sha_t1 = lease.shadow.snapshot("turn-1").expect("snapshot t1");

        let changed = lease
            .shadow
            .changed_files(&lease.initial_sha, Some(&sha_t1))
            .unwrap();
        assert!(changed.contains(&"hello.txt".to_string()));
        assert!(changed.contains(&"extra.txt".to_string()));

        // Rewind to initial_sha -> v1 restored and extra.txt cleaned
        let sha_restored = lease.shadow.restore(&lease.initial_sha).expect("restore");
        assert_eq!(
            fs::read_to_string(lease.path.join("hello.txt")).unwrap(),
            "v1\n"
        );
        assert!(!lease.path.join("extra.txt").exists());
        assert_ne!(sha_restored, sha_t1);

        // Roll forward back to turn 1!
        lease.shadow.restore(&sha_t1).expect("roll forward");
        assert_eq!(
            fs::read_to_string(lease.path.join("hello.txt")).unwrap(),
            "v2\n"
        );
        assert!(lease.path.join("extra.txt").exists());

        // Fork from turn 1 into a sibling worktree
        let forked = mgr
            .fork_from_shadow(repo_dir.path(), &lease.shadow, &sha_t1)
            .expect("fork");
        assert_eq!(
            fs::read_to_string(forked.path.join("hello.txt")).unwrap(),
            "v2\n"
        );
        assert_eq!(
            fs::read_to_string(forked.path.join("extra.txt")).unwrap(),
            "new file\n"
        );

        // User's main repo remained untouched!
        assert_eq!(
            fs::read_to_string(repo_dir.path().join("hello.txt")).unwrap(),
            "v1\n"
        );
        assert!(!repo_dir.path().join("extra.txt").exists());
    }

    #[test]
    fn export_apply_and_remove_leave_only_uncommitted_changes() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        init_sample_repo(repo.path());
        fs::write(repo.path().join("gone.txt"), "bye\n").unwrap();
        run_git(Some(repo.path()), &["add", "."]).unwrap();
        run_git(Some(repo.path()), &["commit", "-m", "two"]).unwrap();
        let head = run_git(Some(repo.path()), &["rev-parse", "HEAD"]).unwrap();

        let mgr = WorktreeManager::new(data.path());
        let lease = mgr.allocate(repo.path(), None).unwrap();
        fs::write(lease.path.join("hello.txt"), "v2\n").unwrap();
        fs::create_dir_all(lease.path.join("src")).unwrap();
        fs::write(lease.path.join("src/new.rs"), "fn x() {}\n").unwrap();
        fs::write(lease.path.join("bin.dat"), [0u8, 159, 146, 150]).unwrap();
        fs::remove_file(lease.path.join("gone.txt")).unwrap();

        let (patch, mut files) = mgr.export_patch(repo.path(), &lease.path).unwrap();
        files.sort();
        assert_eq!(files, ["bin.dat", "gone.txt", "hello.txt", "src/new.rs"]);

        // Dirty tracked file in the user's repo blocks the apply and changes nothing.
        fs::write(repo.path().join("hello.txt"), "local edit\n").unwrap();
        assert!(matches!(
            mgr.apply_to_root(repo.path(), &patch),
            Err(WorktreeError::DirtyRoot(_))
        ));
        run_git(Some(repo.path()), &["checkout", "--", "hello.txt"]).unwrap();

        mgr.apply_to_root(repo.path(), &patch).unwrap();
        assert_eq!(
            fs::read_to_string(repo.path().join("hello.txt")).unwrap(),
            "v2\n"
        );
        assert_eq!(
            fs::read_to_string(repo.path().join("src/new.rs")).unwrap(),
            "fn x() {}\n"
        );
        assert_eq!(
            fs::read(repo.path().join("bin.dat")).unwrap(),
            [0u8, 159, 146, 150]
        );
        assert!(!repo.path().join("gone.txt").exists());
        // No commit, no index change: HEAD unchanged, new files untracked.
        assert_eq!(
            run_git(Some(repo.path()), &["rev-parse", "HEAD"]).unwrap(),
            head
        );
        assert!(
            run_git(Some(repo.path()), &["diff", "--cached", "--name-only"])
                .unwrap()
                .is_empty()
        );

        mgr.remove(repo.path(), &lease.path).unwrap();
        assert!(!lease.path.exists());
        assert!(
            run_git(Some(repo.path()), &["branch", "--list", "anvil/*"])
                .unwrap()
                .is_empty()
        );
        assert!(!lease.shadow.shadow_dir().exists());
    }
}
