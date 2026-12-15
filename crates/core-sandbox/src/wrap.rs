use crate::policy::{SandboxError, SandboxPolicy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// macOS `sandbox-exec` with a generated SBPL profile.
    Seatbelt,
    /// Linux Bubblewrap.
    Bwrap,
    /// Windows: run through `wsl.exe -e` for Linux-sandbox parity.
    Wsl,
    /// No OS confinement; only timeout + process-tree reaping (Windows Job Object / process group).
    None,
}

impl Backend {
    /// Picks the platform default. Linux without `bwrap` is an error rather than a silent
    /// downgrade; pass `Backend::None` explicitly to opt out.
    pub fn detect() -> Result<Self, SandboxError> {
        if cfg!(target_os = "macos") {
            Ok(Self::Seatbelt)
        } else if cfg!(target_os = "linux") {
            let found = std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("bwrap").is_file()));
            if found {
                Ok(Self::Bwrap)
            } else {
                Err(SandboxError::BackendUnavailable(
                    "`bwrap` not found on PATH".into(),
                ))
            }
        } else {
            Ok(Self::None)
        }
    }

    /// Wraps `program args...` for this backend.
    pub(crate) fn wrap(
        self,
        policy: &SandboxPolicy,
        program: &str,
        args: &[String],
    ) -> (String, Vec<String>) {
        let tail = || std::iter::once(program.to_string()).chain(args.iter().cloned());
        match self {
            Self::None => (program.to_string(), args.to_vec()),
            Self::Wsl => (
                "wsl.exe".into(),
                ["-e".to_string()].into_iter().chain(tail()).collect(),
            ),
            Self::Bwrap => (
                "bwrap".into(),
                bwrap_args(policy).into_iter().chain(tail()).collect(),
            ),
            Self::Seatbelt => (
                "sandbox-exec".into(),
                ["-p".to_string(), seatbelt_profile(policy)]
                    .into_iter()
                    .chain(tail())
                    .collect(),
            ),
        }
    }
}

/// Resolves symlinks of an existing path (macOS `/var` is `/private/var` and Seatbelt matches
/// resolved paths); a path that does not exist is returned unchanged.
fn real(p: &std::path::Path) -> std::path::PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}
fn q(p: &std::path::Path) -> String {
    p.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// SBPL profile: allow everything, then confine writes to the worktree (+ temp) and deny secrets.
pub fn seatbelt_profile(p: &SandboxPolicy) -> String {
    let mut s = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    s.push_str(&format!(
        "(allow file-write* (subpath \"{}\"))\n",
        q(&p.worktree_root)
    ));
    s.push_str("(allow file-write* (subpath \"/private/tmp\") (subpath \"/private/var/folders\") (literal \"/dev/null\"))\n");
    for w in &p.writable_paths {
        s.push_str(&format!(
            "(allow file-write* (subpath \"{}\"))\n",
            q(&real(w))
        ));
    }
    for d in &p.deny_paths {
        s.push_str(&format!(
            "(deny file-read* file-write* (subpath \"{}\"))\n",
            q(d)
        ));
    }
    for r in &p.readonly_paths {
        s.push_str(&format!("(deny file-write* (subpath \"{}\"))\n", q(r)));
    }
    if !p.allow_network {
        s.push_str("(deny network*)\n");
    }
    s
}

/// Bubblewrap args: system RO, worktree RW, tmpfs over deny paths, optional `--unshare-net`.
pub fn bwrap_args(p: &SandboxPolicy) -> Vec<String> {
    let s = |x: &str| x.to_string();
    let mut a = vec![
        s("--ro-bind"),
        s("/"),
        s("/"),
        s("--dev"),
        s("/dev"),
        s("--proc"),
        s("/proc"),
        s("--tmpfs"),
        s("/tmp"),
    ];
    let root = p.worktree_root.to_string_lossy().into_owned();
    a.extend([s("--bind"), root.clone(), root.clone()]);
    for w in p.writable_paths.iter().filter(|w| w.exists()) {
        let w = real(w).to_string_lossy().into_owned();
        a.extend([s("--bind"), w.clone(), w]);
    }
    for r in &p.readonly_paths {
        let r = r.to_string_lossy().into_owned();
        a.extend([s("--ro-bind"), r.clone(), r]);
    }
    for d in p.deny_paths.iter().filter(|d| d.exists()) {
        a.extend([s("--tmpfs"), d.to_string_lossy().into_owned()]);
    }
    if !p.allow_network {
        a.push(s("--unshare-net"));
    }
    a.extend([s("--die-with-parent"), s("--chdir"), root]);
    a.push(s("--"));
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seatbelt_confines_writes_and_network() {
        let mut p = SandboxPolicy::new("/work/wt");
        p.deny_paths = vec!["/home/u/.ssh".into()];
        let s = seatbelt_profile(&p);
        assert!(s.contains("(deny file-write*)"));
        assert!(s.contains("(allow file-write* (subpath \"/work/wt\"))"));
        assert!(s.contains("(deny file-read* file-write* (subpath \"/home/u/.ssh\"))"));
        assert!(s.contains("(deny network*)"));
        p.allow_network = true;
        assert!(!seatbelt_profile(&p).contains("deny network"));
    }

    #[test]
    fn seatbelt_allows_writable_paths_before_the_deny_rules() {
        let mut p = SandboxPolicy::new("/work/wt");
        p.deny_paths = vec!["/work/cache/secret".into()];
        let none = seatbelt_profile(&p);
        assert!(!none.contains("(allow file-write* (subpath \"/work/cache\"))"));
        p.writable_paths = vec!["/work/cache".into()];
        let s = seatbelt_profile(&p);
        let allow = s
            .find("(allow file-write* (subpath \"/work/cache\"))")
            .unwrap();
        let deny = s
            .find("(deny file-read* file-write* (subpath \"/work/cache/secret\"))")
            .unwrap();
        assert!(allow < deny);
        assert!(s.find("(deny file-write*)").unwrap() < allow);
    }
    #[test]
    fn writable_paths_are_canonicalized_and_bwrap_binds_only_existing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let real_dir = dir.path().join("real");
        std::fs::create_dir(&real_dir).unwrap();
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&real_dir, &link).unwrap();
            let mut p = SandboxPolicy::new("/work/wt");
            p.writable_paths = vec![link, dir.path().join("missing")];
            let want = real_dir.canonicalize().unwrap();
            assert!(seatbelt_profile(&p).contains(&format!("(subpath \"{}\")", want.display())));
            let a = bwrap_args(&p).join(" ");
            assert!(a.contains(&format!("--bind {0} {0}", want.display())));
            assert!(!a.contains("missing"));
        }
    }
    #[test]
    fn bwrap_binds_worktree_and_unshares_net() {
        let p = SandboxPolicy::new("/work/wt");
        let a = bwrap_args(&p).join(" ");
        assert!(a.contains("--bind /work/wt /work/wt"));
        assert!(a.contains("--unshare-net"));
        assert!(a.ends_with("--"));
        let (prog, args) = Backend::Bwrap.wrap(&p, "ls", &["-l".into()]);
        assert_eq!(prog, "bwrap");
        assert_eq!(&args[args.len() - 2..], ["ls", "-l"]);
    }

    #[test]
    fn wsl_wraps_with_dash_e() {
        let p = SandboxPolicy::new(".");
        let (prog, args) = Backend::Wsl.wrap(&p, "kiro-cli", &["acp".into()]);
        assert_eq!(
            (prog.as_str(), args.as_slice()),
            (
                "wsl.exe",
                &["-e".to_string(), "kiro-cli".into(), "acp".into()][..]
            )
        );
    }
}
#[cfg(all(test, target_os = "macos"))]
mod real_sandbox {
    use super::*;
    fn write_via_sandbox(policy: SandboxPolicy, target: &std::path::Path) -> bool {
        let out = std::process::Command::new("sandbox-exec")
            .args(["-p", &seatbelt_profile(&policy), "/usr/bin/touch"])
            .arg(target)
            .output()
            .unwrap();
        out.status.success()
    }

    #[test]
    fn writable_path_accepts_writes_and_a_sibling_is_denied() {
        if Backend::detect().is_err() || !std::path::Path::new("/usr/bin/sandbox-exec").exists() {
            eprintln!("skipped: no sandbox backend on this host");
            return;
        }
        // Under $HOME (not /tmp or /var/folders, which Seatbelt always allows).
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let base = tempfile::Builder::new()
            .prefix("anvil-sbx-")
            .tempdir_in(home)
            .unwrap();
        let (wt, ok, sibling) = (
            base.path().join("wt"),
            base.path().join("ok"),
            base.path().join("sibling"),
        );
        for d in [&wt, &ok, &sibling] {
            std::fs::create_dir(d).unwrap();
        }
        let mut p = SandboxPolicy::new(&wt);
        p.writable_paths = vec![ok.clone()];
        assert!(
            write_via_sandbox(p.clone(), &ok.join("f")),
            "write to the writable path"
        );
        assert!(ok.join("f").exists());
        assert!(
            !write_via_sandbox(p, &sibling.join("f")),
            "sibling must be denied"
        );
        assert!(!sibling.join("f").exists());
    }
}
