//! Gate proposal from file presence only (design section 4). Never executes, never writes.
use anvil_protocol::{GateConfig, GateStep, StepKind};

/// Rust steps cold-build the workspace, so they get a longer default than 300 s.
const RUST_TIMEOUT_S: u32 = 900;

fn step(name: &str, kind: StepKind, argv: &[&str], timeout_s: Option<u32>) -> GateStep {
    GateStep {
        name: name.into(),
        kind,
        argv: argv.iter().map(|s| s.to_string()).collect(),
        cwd: None,
        timeout_s,
    }
}

fn rust() -> Vec<GateStep> {
    let t = Some(RUST_TIMEOUT_S);
    let clippy = [
        "cargo",
        "clippy",
        "--workspace",
        "--all-targets",
        "--offline",
        "--",
        "-D",
        "warnings",
    ];
    vec![
        step("lint", StepKind::Lint, &clippy, t),
        step(
            "typecheck",
            StepKind::Typecheck,
            &["cargo", "check", "--workspace", "--offline"],
            t,
        ),
        step(
            "test",
            StepKind::Test,
            &["cargo", "test", "--workspace", "--offline"],
            t,
        ),
    ]
}

fn node(text: &str) -> Vec<GateStep> {
    let scripts = serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("scripts").cloned());
    [
        ("lint", StepKind::Lint),
        ("typecheck", StepKind::Typecheck),
        ("test", StepKind::Test),
    ]
    .into_iter()
    .filter(|(n, _)| scripts.as_ref().is_some_and(|s| s.get(n).is_some()))
    .map(|(n, k)| step(n, k, &["npm", "run", n], None))
    .collect()
}

fn python(text: &str) -> Vec<GateStep> {
    let doc = toml::from_str::<toml::Table>(text).unwrap_or_default();
    let tool = doc.get("tool");
    let has = |k: &str| tool.and_then(|t| t.get(k)).is_some();
    let mut v = vec![];
    if has("ruff") {
        v.push(step("lint", StepKind::Lint, &["ruff", "check", "."], None));
    }
    if has("mypy") {
        v.push(step("typecheck", StepKind::Typecheck, &["mypy", "."], None));
    }
    if tool
        .and_then(|t| t.get("pytest"))
        .and_then(|p| p.get("ini_options"))
        .is_some()
    {
        v.push(step("test", StepKind::Test, &["pytest", "-q"], None));
    }
    v
}

fn go() -> Vec<GateStep> {
    vec![
        step("vet", StepKind::Lint, &["go", "vet", "./..."], None),
        step("test", StepKind::Test, &["go", "test", "./..."], None),
    ]
}

/// First matching manifest wins; a manifest that yields no step is skipped.
pub fn detect(read: &dyn Fn(&str) -> Option<String>) -> Option<GateConfig> {
    let steps = [
        read("Cargo.toml").map(|_| rust()),
        read("package.json").map(|t| node(&t)),
        read("pyproject.toml").map(|t| python(&t)),
        read("go.mod").map(|_| go()),
    ]
    .into_iter()
    .flatten()
    .find(|s| !s.is_empty())?;
    Some(GateConfig {
        version: 1,
        fail_fast: true,
        steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn run(files: &[(&str, &str)]) -> Option<GateConfig> {
        let m: HashMap<String, String> = files
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        detect(&|n| m.get(n).cloned())
    }

    fn names(c: &GateConfig) -> Vec<&str> {
        c.steps.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn each_ecosystem_and_first_match_order() {
        let rust = run(&[
            ("Cargo.toml", ""),
            ("package.json", r#"{"scripts":{"test":"x"}}"#),
        ])
        .unwrap();
        assert_eq!(names(&rust), ["lint", "typecheck", "test"]);
        assert!(rust.steps.iter().all(|s| s.timeout_s == Some(900)));
        assert_eq!(
            rust.steps[1].argv,
            ["cargo", "check", "--workspace", "--offline"]
        );

        let node = run(&[(
            "package.json",
            r#"{"scripts":{"lint":"a","test":"b","build":"c"}}"#,
        )])
        .unwrap();
        assert_eq!(names(&node), ["lint", "test"]);
        assert_eq!(node.steps[0].argv, ["npm", "run", "lint"]);

        let py = run(&[(
            "pyproject.toml",
            "[tool.ruff]\n[tool.mypy]\n[tool.pytest.ini_options]\n",
        )])
        .unwrap();
        let progs: Vec<_> = py.steps.iter().map(|s| s.argv[0].as_str()).collect();
        assert_eq!(progs, ["ruff", "mypy", "pytest"]);

        let go = run(&[("go.mod", "module x\n")]).unwrap();
        assert_eq!(go.steps[0].argv, ["go", "vet", "./..."]);
        assert_eq!(go.steps[1].argv, ["go", "test", "./..."]);
    }

    #[test]
    fn manifest_without_steps_falls_through_and_nothing_gives_none() {
        let c = run(&[
            ("package.json", r#"{"scripts":{}}"#),
            ("go.mod", "module x"),
        ])
        .unwrap();
        assert_eq!(c.steps[0].argv[0], "go");
        assert!(run(&[("package.json", "not json")]).is_none());
        assert!(run(&[]).is_none());
    }

    #[test]
    fn every_detected_gate_passes_validation() {
        let all: [&[(&str, &str)]; 4] = [
            &[("Cargo.toml", "")],
            &[(
                "package.json",
                r#"{"scripts":{"lint":"a","typecheck":"b","test":"c"}}"#,
            )],
            &[(
                "pyproject.toml",
                "[tool.ruff]\n[tool.mypy]\n[tool.pytest.ini_options]",
            )],
            &[("go.mod", "")],
        ];
        for f in all {
            super::super::gate_cfg::validate(&run(f).unwrap()).unwrap();
        }
    }
}
