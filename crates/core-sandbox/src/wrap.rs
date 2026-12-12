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
