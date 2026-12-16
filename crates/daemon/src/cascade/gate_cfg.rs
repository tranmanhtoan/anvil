//! Gate configuration validation (design section 4). Pure: no I/O.
use std::collections::HashSet;

use anvil_protocol::{GateConfig, GateStep};

pub const DEFAULT_TIMEOUT_S: u32 = 300;
pub const MAX_TIMEOUT_S: u32 = 1800;
pub const MAX_TOTAL_S: u32 = 3600;
/// Largest accepted gate body or `.anvil/gate.toml`.
pub const MAX_BODY: usize = 64 * 1024;
const SHELLS: [&str; 8] = [
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "cmd",
    "powershell",
    "pwsh",
];

fn escapes(p: &str) -> bool {
    p.starts_with('/')
        || p.starts_with('\\')
        || p.as_bytes().get(1) == Some(&b':')
        || p.split(['/', '\\']).any(|c| c == "..")
}

fn check_step(i: usize, s: &GateStep) -> Result<u32, String> {
    let at = |f: &str| format!("step[{i}].{f}");
    let n = &s.name;
    if n.is_empty()
        || n.len() > 40
        || !n
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(format!("{}: 1-40 chars of [a-z0-9_-]", at("name")));
    }
    if s.argv.is_empty() || s.argv.len() > 32 {
        return Err(format!("{}: 1-32 entries", at("argv")));
    }
    for (j, a) in s.argv.iter().enumerate() {
        if a.is_empty() || a.len() > 1024 || a.contains('\0') {
            return Err(format!(
                "{}: 1-1024 chars, no NUL",
                at(&format!("argv[{j}]"))
            ));
        }
    }
    let prog = &s.argv[0];
    let bare = !prog.contains(['/', '\\']);
    if !bare && !(prog.starts_with("./") && !prog.contains('\\') && !escapes(prog)) {
        return Err(format!(
            "{}: a bare program name or a ./relative path",
            at("argv[0]")
        ));
    }
    let stem = prog.to_ascii_lowercase();
    let stem = stem.strip_suffix(".exe").unwrap_or(&stem);
    if bare && SHELLS.contains(&stem) {
        return Err(format!(
            "{}: shell interpreters are not allowed",
            at("argv[0]")
        ));
    }
    if let Some(cwd) = &s.cwd
        && (cwd.is_empty() || cwd.contains('\0') || escapes(cwd))
    {
        return Err(format!("{}: relative path without ..", at("cwd")));
    }
    match s.timeout_s {
        Some(t) if t == 0 || t > MAX_TIMEOUT_S => {
            Err(format!("{}: 1-{MAX_TIMEOUT_S}", at("timeout_s")))
        }
        t => Ok(t.unwrap_or(DEFAULT_TIMEOUT_S)),
    }
}

/// Checks a gate against the rules of design section 4. The error names the offending field.
pub fn validate(cfg: &GateConfig) -> Result<(), String> {
    if cfg.version != 1 {
        return Err("version: must be 1".into());
    }
    if cfg.steps.is_empty() || cfg.steps.len() > 8 {
        return Err("step: 1-8 steps".into());
    }
    let (mut names, mut total) = (HashSet::new(), 0u32);
    for (i, s) in cfg.steps.iter().enumerate() {
        total += check_step(i, s)?;
        if !names.insert(s.name.as_str()) {
            return Err(format!("step[{i}].name: duplicate"));
        }
    }
    if total > MAX_TOTAL_S {
        return Err(format!(
            "step: timeouts add up to {total} s, the cap is {MAX_TOTAL_S}"
        ));
    }
    Ok(())
}

pub fn timeout_of(s: &GateStep) -> u32 {
    s.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S)
}

/// Parses and validates a `.anvil/gate.toml` body.
pub fn parse_toml(text: &str) -> Result<GateConfig, String> {
    if text.len() > MAX_BODY {
        return Err("gate file is larger than 64 KiB".into());
    }
    let cfg: GateConfig = toml::from_str(text).map_err(|e| e.message().to_string())?;
    validate(&cfg)?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_protocol::StepKind;

    fn cfg() -> GateConfig {
        GateConfig {
            version: 1,
            fail_fast: true,
            steps: vec![GateStep {
                name: "t".into(),
                kind: StepKind::Test,
                argv: vec!["cargo".into(), "test".into()],
                cwd: None,
                timeout_s: None,
            }],
        }
    }

    fn with(f: impl FnOnce(&mut GateConfig)) -> Result<(), String> {
        let mut c = cfg();
        f(&mut c);
        validate(&c)
    }

    fn step(name: &str, timeout_s: Option<u32>) -> GateStep {
        GateStep {
            name: name.into(),
            timeout_s,
            ..cfg().steps[0].clone()
        }
    }

    #[test]
    fn valid_config_and_rejection_table() {
        assert!(validate(&cfg()).is_ok());
        type Edit = Box<dyn FnOnce(&mut GateConfig)>;
        let cases: Vec<(&str, Edit, &str)> = vec![
            ("version", Box::new(|c| c.version = 2), "version"),
            ("no steps", Box::new(|c| c.steps.clear()), "step"),
            (
                "nine steps",
                Box::new(|c| c.steps = (0..9).map(|i| step(&format!("s{i}"), None)).collect()),
                "step",
            ),
            (
                "upper name",
                Box::new(|c| c.steps[0].name = "Bad".into()),
                "name",
            ),
            ("empty name", Box::new(|c| c.steps[0].name.clear()), "name"),
            (
                "long name",
                Box::new(|c| c.steps[0].name = "a".repeat(41)),
                "name",
            ),
            (
                "duplicate",
                Box::new(|c| c.steps.push(c.steps[0].clone())),
                "duplicate",
            ),
            ("empty argv", Box::new(|c| c.steps[0].argv.clear()), "argv"),
            (
                "33 argv",
                Box::new(|c| c.steps[0].argv = vec!["x".into(); 33]),
                "argv",
            ),
            (
                "empty arg",
                Box::new(|c| c.steps[0].argv.push(String::new())),
                "argv[2]",
            ),
            (
                "long arg",
                Box::new(|c| c.steps[0].argv.push("a".repeat(1025))),
                "argv[2]",
            ),
            (
                "nul arg",
                Box::new(|c| c.steps[0].argv.push("a\0b".into())),
                "argv[2]",
            ),
            (
                "absolute",
                Box::new(|c| c.steps[0].argv[0] = "/bin/ls".into()),
                "argv[0]",
            ),
            (
                "backslash",
                Box::new(|c| c.steps[0].argv[0] = "a\\b".into()),
                "argv[0]",
            ),
            (
                "subdir path",
                Box::new(|c| c.steps[0].argv[0] = "bin/x".into()),
                "argv[0]",
            ),
            (
                "dotdot",
                Box::new(|c| c.steps[0].argv[0] = "./../x".into()),
                "argv[0]",
            ),
            (
                "bash",
                Box::new(|c| c.steps[0].argv[0] = "bash".into()),
                "shell",
            ),
            (
                "PowerShell.exe",
                Box::new(|c| c.steps[0].argv[0] = "PowerShell.exe".into()),
                "shell",
            ),
            (
                "cwd abs",
                Box::new(|c| c.steps[0].cwd = Some("/x".into())),
                "cwd",
            ),
            (
                "cwd dotdot",
                Box::new(|c| c.steps[0].cwd = Some("a/../..".into())),
                "cwd",
            ),
            (
                "cwd drive",
                Box::new(|c| c.steps[0].cwd = Some("C:x".into())),
                "cwd",
            ),
            (
                "timeout 0",
                Box::new(|c| c.steps[0].timeout_s = Some(0)),
                "timeout_s",
            ),
            (
                "timeout big",
                Box::new(|c| c.steps[0].timeout_s = Some(1801)),
                "timeout_s",
            ),
            (
                "total",
                Box::new(|c| {
                    c.steps = (0..3).map(|i| step(&format!("s{i}"), Some(1500))).collect()
                }),
                "add up",
            ),
        ];
        for (label, f, want) in cases {
            let e = with(f).expect_err(label);
            assert!(e.contains(want), "{label}: {e}");
        }
    }

    #[test]
    fn accepts_relative_program_cwd_and_exe_suffix() {
        assert!(with(|c| c.steps[0].argv[0] = "./gradlew".into()).is_ok());
        assert!(with(|c| c.steps[0].cwd = Some("crates/a".into())).is_ok());
        assert!(with(|c| c.steps[0].argv[0] = "cargo.exe".into()).is_ok());
    }

    #[test]
    fn toml_parse_rejects_unknown_fields_shells_and_big_bodies() {
        let ok =
            "version = 1\n[[step]]\nname = \"t\"\nkind = \"test\"\nargv = [\"go\", \"test\"]\n";
        assert!(parse_toml(ok).is_ok());
        assert!(parse_toml(&format!("{ok}bogus = 1\n")).is_err());
        let sh = "version = 1\n[[step]]\nname = \"t\"\nkind = \"test\"\nargv = [\"sh\"]\n";
        assert!(parse_toml(sh).is_err());
        assert!(parse_toml(&format!("{ok}#{}", "x".repeat(MAX_BODY))).is_err());
    }
}
