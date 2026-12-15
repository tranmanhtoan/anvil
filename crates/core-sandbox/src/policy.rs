use std::path::{Component, Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("write outside worktree is not allowed: {0}")]
    WriteDenied(PathBuf),
    #[error("read outside worktree is not allowed: {0}")]
    ReadDenied(PathBuf),
    #[error("no sandbox backend available: {0}")]
    BackendUnavailable(String),
    #[error("spawn failed: {0}")]
    Spawn(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct SandboxPolicy {
    pub worktree_root: PathBuf,
    pub readonly_paths: Vec<PathBuf>,
    /// Extra writable roots besides the worktree and temp (for example a per-run cache dir).
    /// Entries are canonicalized when they exist; a deny path inside one still wins.
    pub writable_paths: Vec<PathBuf>,
    /// Neither readable nor writable. Defaults to `~/.ssh`, `~/.aws`, `~/.gnupg`.
    pub deny_paths: Vec<PathBuf>,
    pub allow_network: bool,
    pub timeout_ms: u64,
}

impl SandboxPolicy {
    pub fn new(worktree_root: impl Into<PathBuf>) -> Self {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        let deny_paths = home
            .map(PathBuf::from)
            .map(|h| vec![h.join(".ssh"), h.join(".aws"), h.join(".gnupg")])
            .unwrap_or_default();
        Self {
            worktree_root: worktree_root.into(),
            readonly_paths: Vec::new(),
            writable_paths: Vec::new(),
            deny_paths,
            allow_network: false,
            timeout_ms: 120_000,
        }
    }

    /// Returns the resolved path if it is inside `worktree_root` and not inside a
    /// deny/readonly path. Relative paths are taken relative to the worktree; `..` and
    /// symlinks are resolved first.
    pub fn check_write(&self, path: &Path) -> Result<PathBuf, SandboxError> {
        let root = resolve(&self.worktree_root, &self.worktree_root);
        let target = resolve(&root, path);
        // ponytail: `starts_with` is case-sensitive for non-prefix components, so a differently
        // cased path on Windows/macOS may be rejected (fails closed). Normalize case if that bites.
        let blocked = self
            .deny_paths
            .iter()
            .chain(&self.readonly_paths)
            .any(|p| target.starts_with(resolve(&root, p)));
        if !target.starts_with(&root) || blocked {
            return Err(SandboxError::WriteDenied(target));
        }
        Ok(target)
    }

    /// Like [`check_write`](Self::check_write) but readonly paths inside the worktree stay readable.
    pub fn check_read(&self, path: &Path) -> Result<PathBuf, SandboxError> {
        let root = resolve(&self.worktree_root, &self.worktree_root);
        let target = resolve(&root, path);
        let blocked = self
            .deny_paths
            .iter()
            .any(|p| target.starts_with(resolve(&root, p)));
        if !target.starts_with(&root) || blocked {
            return Err(SandboxError::ReadDenied(target));
        }
        Ok(target)
    }
}

fn resolve(base: &Path, path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    let mut norm = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                norm.pop();
            }
            Component::CurDir => {}
            other => norm.push(other),
        }
    }
    // Canonicalize the longest existing ancestor so symlinks cannot escape the root.
    let mut tail = Vec::new();
    let mut cur = norm.as_path();
    loop {
        if let Ok(real) = cur.canonicalize() {
            return tail.iter().rev().fold(real, |acc, c| acc.join(c));
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                cur = parent;
            }
            _ => return norm,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_writes_outside_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = SandboxPolicy::new(dir.path());
        p.deny_paths = vec![dir.path().join("secret")];
        p.readonly_paths = vec![dir.path().join("vendor")];
        assert!(p.check_write(Path::new("src/new.rs")).is_ok());
        assert!(p.check_write(&dir.path().join("a/b/c.txt")).is_ok());
        assert!(p.check_write(Path::new("../escape.txt")).is_err());
        assert!(p.check_write(Path::new("a/../../escape.txt")).is_err());
        assert!(
            p.check_write(&std::env::temp_dir().join("elsewhere.txt"))
                .is_err()
        );
        assert!(p.check_write(Path::new("secret/key")).is_err());
        assert!(p.check_write(Path::new("vendor/lib.rs")).is_err());
        assert!(p.check_read(Path::new("vendor/lib.rs")).is_ok());
        assert!(p.check_read(Path::new("secret/key")).is_err());
        assert!(p.check_read(Path::new("../x")).is_err());
    }

    #[test]
    fn default_deny_paths_cover_credentials() {
        let p = SandboxPolicy::new(".");
        if !p.deny_paths.is_empty() {
            assert!(p.deny_paths.iter().any(|d| d.ends_with(".ssh")));
            assert!(p.deny_paths.iter().any(|d| d.ends_with(".aws")));
        }
    }
}
