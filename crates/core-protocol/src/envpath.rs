//! A usable `PATH` for apps started from the macOS Dock/Spotlight, which only get
//! `/usr/bin:/bin:/usr/sbin:/sbin` and so cannot find `kiro-cli`, `codex`, `claude`, `python3`...

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Where user-installed command-line tools usually live (unix only; Windows GUI apps inherit
/// the user's PATH).
pub fn well_known_bin_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    if cfg!(windows) {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    if let Some(h) = home {
        for rel in [
            ".local/bin",
            ".cargo/bin",
            ".npm-global/bin",
            ".bun/bin",
            ".volta/bin",
            ".lmstudio/bin",
            ".gemini/bin", // Antigravity CLI (`agy`)
            ".opencode/bin",
            ".claude/local", // Claude Code's local install
        ] {
            dirs.push(h.join(rel));
        }
    }
    dirs.extend(["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"].map(PathBuf::from));
    dirs
}

/// `current` followed by every well-known tool directory that exists and is not already in it.
pub fn augmented_path(current: Option<&OsStr>, home: Option<&Path>) -> OsString {
    let mut entries: Vec<PathBuf> = current
        .map(|c| std::env::split_paths(c).collect())
        .unwrap_or_default();
    for dir in well_known_bin_dirs(home) {
        if dir.is_dir() && !entries.contains(&dir) {
            entries.push(dir);
        }
    }
    std::env::join_paths(entries)
        .unwrap_or_else(|_| current.map(OsStr::to_os_string).unwrap_or_default())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn appends_existing_tool_dirs_once_and_keeps_the_original_order() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".local/bin")).unwrap();
        std::fs::create_dir_all(home.path().join(".cargo/bin")).unwrap();
        let cargo = home.path().join(".cargo/bin");
        let current = std::env::join_paths(["/usr/bin", "/bin", cargo.to_str().unwrap()]).unwrap();

        let out = augmented_path(Some(&current), Some(home.path()));
        let parts: Vec<PathBuf> = std::env::split_paths(&out).collect();
        assert_eq!(
            &parts[..3],
            &[
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
                cargo.clone()
            ]
        );
        assert!(parts.contains(&home.path().join(".local/bin")));
        assert_eq!(
            parts.iter().filter(|p| **p == cargo).count(),
            1,
            "no duplicates"
        );
        assert!(
            !parts.contains(&home.path().join(".bun/bin")),
            "dirs that do not exist are skipped"
        );
    }

    #[test]
    fn works_without_a_current_path_or_home() {
        let out = augmented_path(None, None);
        for p in std::env::split_paths(&out) {
            assert!(p.is_dir());
        }
    }
}
