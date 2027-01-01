//! Pure and filesystem helpers of the gate runner: environment allowlist, bounded output
//! buffer, dependency-directory links and program lookup (design section 5).
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Output kept per step: the first and the last `HALF` bytes.
pub const HALF: usize = 512 * 1024;

/// The gate environment, built from nothing (`SandboxedCommand::clear_env`). `daemon` reads the
/// daemon's own environment; nothing else is copied, so `ANVIL_*` and tokens never reach a gate.
pub fn gate_env(
    daemon: &dyn Fn(&str) -> Option<String>,
    cache_dir: &Path,
    target_dir: &Path,
) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = ["PATH", "HOME", "SystemRoot", "RUSTUP_HOME", "CARGO_HOME"]
        .into_iter()
        .filter_map(|k| daemon(k).map(|val| (k.to_string(), val)))
        .collect();
    let c = |sub: &str| cache_dir.join(sub).to_string_lossy().into_owned();
    v.extend(
        [
            ("CI", "1".to_string()),
            ("LC_ALL", "C".into()),
            ("TMPDIR", c("tmp")),
            ("GOCACHE", c("go")),
            ("npm_config_cache", c("npm")),
            ("XDG_CACHE_HOME", c("xdg")),
            ("PIP_CACHE_DIR", c("pip")),
            ("PYTHONDONTWRITEBYTECODE", "1".into()),
            (
                "CARGO_TARGET_DIR",
                target_dir.to_string_lossy().into_owned(),
            ),
        ]
        .map(|(k, val)| (k.to_string(), val)),
    );
    v
}

/// Cargo's shared download caches that an offline build writes into (design 5, "Cargo").
pub fn cargo_writable(daemon: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let home = daemon("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| daemon("HOME").map(|h| Path::new(&h).join(".cargo")));
    let Some(home) = home else { return vec![] };
    ["registry", "git", ".package-cache"]
        .into_iter()
        .map(|n| home.join(n))
        .filter(|p| p.exists())
        .collect()
}

/// Keeps the first and the last [`HALF`] bytes of a stream; the middle is counted, not stored.
#[derive(Default)]
pub struct Bounded {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    omitted: u64,
}

impl Bounded {
    pub fn push(&mut self, mut chunk: &[u8]) {
        if self.head.len() < HALF {
            let n = (HALF - self.head.len()).min(chunk.len());
            self.head.extend_from_slice(&chunk[..n]);
            chunk = &chunk[n..];
        }
        self.tail.extend(chunk);
        if self.tail.len() > HALF {
            let extra = self.tail.len() - HALF;
            self.tail.drain(..extra);
            self.omitted += extra as u64;
        }
    }

    pub fn into_text(self) -> String {
        let mut out = self.head;
        if self.omitted > 0 {
            out.extend(format!("\n[... {} bytes omitted ...]\n", self.omitted).bytes());
        }
        out.extend(self.tail);
        String::from_utf8_lossy(&out).into_owned()
    }
}

/// Whether `prog` resolves: a `./` path inside `cwd`, or a bare name on `path`.
pub fn program_exists(prog: &str, path: Option<&str>, cwd: &Path) -> bool {
    if prog.contains('/') {
        return cwd.join(prog).is_file();
    }
    let Some(path) = path else { return false };
    std::env::split_paths(path).any(|d| {
        let p = d.join(prog);
        p.is_file() || cfg!(windows) && p.with_extension("exe").is_file()
    })
}

/// Dependency directories that are ignored by git, so a bare worktree lacks them (review 1b).
#[cfg(unix)]
const DEP_DIRS: [&str; 2] = ["node_modules", ".venv"];

/// Symlinks the project's `node_modules` and `.venv` into the worktree for one gate run. The
/// sandbox allows writes only under the worktree and the cache roots, so a write through the
/// link resolves outside them and is refused. Dropping this removes the links, so they never
/// reach an exported patch.
pub struct DepLinks(Vec<PathBuf>);

impl DepLinks {
    #[cfg(not(unix))]
    pub fn new(_project_root: &Path, _worktree: &Path) -> Self {
        Self(Vec::new())
    }

    #[cfg(unix)]
    pub fn new(project_root: &Path, worktree: &Path) -> Self {
        let mut made = vec![];
        for n in DEP_DIRS {
            let (src, dst) = (project_root.join(n), worktree.join(n));
            let Ok(src) = src.canonicalize() else {
                continue;
            };
            if !src.is_dir() || dst.symlink_metadata().is_ok() {
                continue;
            }
            if std::os::unix::fs::symlink(&src, &dst).is_ok() {
                made.push(dst);
            }
        }
        Self(made)
    }

    #[cfg(all(test, unix))]
    pub fn paths(&self) -> &[PathBuf] {
        &self.0
    }
}

impl Drop for DepLinks {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_is_an_allowlist_without_secrets() {
        let daemon = |k: &str| match k {
            "PATH" => Some("/bin".into()),
            "HOME" => Some("/h".into()),
            "ANVIL_TEST_SECRET" => Some("s3cret".into()),
            "GITHUB_TOKEN" => Some("t".into()),
            _ => None,
        };
        let env = gate_env(&daemon, Path::new("/c"), Path::new("/t"));
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert!(
            !keys
                .iter()
                .any(|k| k.contains("SECRET") || k.contains("TOKEN"))
        );
        assert!(!env.iter().any(|(_, v)| v == "s3cret"));
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("PATH"), Some("/bin"));
        assert_eq!(get("CI"), Some("1"));
        assert_eq!(get("CARGO_TARGET_DIR"), Some("/t"));
        assert_eq!(get("TMPDIR").map(Path::new), Some(Path::new("/c/tmp")));
        assert_eq!(get("RUSTUP_HOME"), None);
    }

    #[test]
    fn bounded_keeps_head_and_tail_with_a_marker() {
        let mut b = Bounded::default();
        let total = 3 * HALF + 123;
        let data: Vec<u8> = (0..total).map(|i| (i % 90) as u8 + 32).collect();
        for c in data.chunks(8191) {
            b.push(c);
        }
        let text = b.into_text();
        assert!(text.len() <= 2 * HALF + 64);
        assert!(text.contains(&format!("[... {} bytes omitted ...]", total - 2 * HALF)));
        let mut small = Bounded::default();
        small.push(b"abc");
        assert_eq!(small.into_text(), "abc");
    }

    #[test]
    fn program_lookup_uses_the_given_path_and_cwd() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("tool"), "").unwrap();
        let p = d.path().to_string_lossy().into_owned();
        assert!(program_exists("tool", Some(&p), Path::new("/")));
        assert!(!program_exists("nope", Some(&p), Path::new("/")));
        assert!(!program_exists("tool", None, Path::new("/")));
        assert!(program_exists("./tool", None, d.path()));
    }

    #[cfg(unix)]
    #[test]
    fn dep_links_are_created_only_when_missing_and_removed_on_drop() {
        let (proj, wt) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir(proj.path().join("node_modules")).unwrap();
        std::fs::create_dir(proj.path().join(".venv")).unwrap();
        std::fs::create_dir(wt.path().join(".venv")).unwrap(); // already present: left alone
        let links = DepLinks::new(proj.path(), wt.path());
        assert_eq!(links.paths().len(), 1);
        assert!(
            wt.path()
                .join("node_modules")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        drop(links);
        assert!(wt.path().join("node_modules").symlink_metadata().is_err());
        assert!(wt.path().join(".venv").is_dir());
    }
}
