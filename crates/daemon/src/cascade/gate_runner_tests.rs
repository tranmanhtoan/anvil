//! `ProcessGateRunner` through the real sandbox backend. Process tests use `git`, `env`, `sleep`
//! and `head`; on a host without a confining backend they assert the fail-closed `error` instead.
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anvil_protocol::{GateConfig, GateOutcome, GateResult, GateStep, StepKind, StepStatus};
use anvil_sandbox::Backend;

use super::cancel::Cancel;
use super::gate_env::{HALF, gate_env};
use super::gate_runner::{GateJob, GateRunner, ProcessGateRunner};

fn st(name: &str, argv: &[&str], timeout_s: u32) -> GateStep {
    GateStep {
        name: name.into(),
        kind: StepKind::Custom,
        argv: argv.iter().map(|s| s.to_string()).collect(),
        cwd: None,
        timeout_s: Some(timeout_s),
    }
}

fn gate(steps: Vec<GateStep>, fail_fast: bool) -> GateConfig {
    GateConfig {
        version: 1,
        fail_fast,
        steps,
    }
}

fn sandboxed() -> bool {
    matches!(Backend::detect(), Ok(Backend::Seatbelt | Backend::Bwrap))
}

async fn run_in(r: &ProcessGateRunner, cfg: &GateConfig, wt: &Path, cancel: &Cancel) -> GateResult {
    let label = format!("t-{}", uuid::Uuid::new_v4().simple());
    let job = GateJob {
        cfg,
        worktree: wt,
        project_id: "p",
        project_root: wt,
        label: &label,
    };
    r.run(&job, cancel).await
}

async fn run(data: &Path, cfg: &GateConfig, wt: &Path) -> GateResult {
    run_in(&ProcessGateRunner::new(data), cfg, wt, &Cancel::default()).await
}

/// On a host without a backend a gate must be `error`; returns true when the test is done.
fn unsandboxed_ok(r: &GateResult) -> bool {
    if sandboxed() {
        return false;
    }
    assert_eq!(r.result, GateOutcome::Error, "{r:?}");
    assert!(r.error.as_deref().unwrap().contains("gate_unavailable"));
    true
}

#[tokio::test]
async fn passed_failed_and_missing_program() {
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ok = run(
        d.path(),
        &gate(vec![st("v", &["git", "--version"], 30)], true),
        w.path(),
    )
    .await;
    if unsandboxed_ok(&ok) {
        return;
    }
    assert_eq!(ok.result, GateOutcome::Passed, "{ok:?}");
    assert_eq!(ok.steps[0].status, StepStatus::Passed);

    let bad = run(
        d.path(),
        &gate(vec![st("b", &["git", "bogus-subcommand"], 30)], true),
        w.path(),
    )
    .await;
    assert_eq!(bad.result, GateOutcome::Failed);
    assert_eq!(bad.failed_step.as_deref(), Some("b"));
    assert_eq!(bad.exit_code, Some(1));
    let trace = bad.trace.unwrap();
    assert!(
        trace.output.contains("bogus-subcommand"),
        "{}",
        trace.output
    );

    let miss = run(
        d.path(),
        &gate(vec![st("m", &["anvil-no-such-program"], 30)], true),
        w.path(),
    )
    .await;
    assert_eq!(miss.result, GateOutcome::Error);
    assert!(miss.error.unwrap().contains("program not found"));
}

#[tokio::test]
async fn fail_fast_skips_the_rest_and_off_runs_everything() {
    if !sandboxed() {
        return;
    }
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let steps = vec![
        st("a", &["git", "bogus-subcommand"], 30),
        st("b", &["git", "--version"], 30),
    ];
    let fast = run(d.path(), &gate(steps.clone(), true), w.path()).await;
    assert_eq!(fast.steps[1].status, StepStatus::Skipped);
    let all = run(d.path(), &gate(steps, false), w.path()).await;
    assert_eq!(all.steps[1].status, StepStatus::Passed);
    assert_eq!(all.failed_step.as_deref(), Some("a"));
}

#[tokio::test]
async fn no_backend_is_error_and_spawns_nothing() {
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cfg = gate(vec![st("t", &["touch", "marker"], 30)], true);
    for backend in [
        Ok(Backend::None),
        Ok(Backend::Wsl),
        Err("no bwrap".to_string()),
    ] {
        let r = ProcessGateRunner::new(d.path()).with(backend, 2, Arc::new(|_| None));
        assert!(r.runnable().is_err());
        let res = run_in(&r, &cfg, w.path(), &Cancel::default()).await;
        assert_eq!(res.result, GateOutcome::Error);
        assert_eq!(res.steps[0].status, StepStatus::Skipped);
        assert!(!w.path().join("marker").exists(), "ran unsandboxed");
    }
}

#[tokio::test]
async fn timeout_is_a_failure_within_the_step_timeout_plus_two_seconds() {
    if !sandboxed() {
        return;
    }
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let t = Instant::now();
    let r = run(
        d.path(),
        &gate(vec![st("s", &["sleep", "30"], 1)], true),
        w.path(),
    )
    .await;
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert_eq!((r.result, r.timed_out), (GateOutcome::Failed, true));
    assert!(r.trace.unwrap().timed_out);
}

#[tokio::test]
async fn child_environment_is_exactly_the_allowlist() {
    if !sandboxed() {
        return;
    }
    let (d, w, c) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let fake = |k: &str| match k {
        "PATH" | "HOME" => std::env::var(k).ok(),
        "ANVIL_TEST_SECRET" | "OPENAI_API_KEY" => Some("s3cret".into()),
        _ => None,
    };
    let r =
        ProcessGateRunner::new(d.path()).with(Ok(Backend::detect().unwrap()), 2, Arc::new(fake));
    let target = d.path().join("gate-target/p");
    let env = gate_env(&fake, c.path(), &target);
    let wt = w.path().canonicalize().unwrap();
    let ex = r
        .exec(
            Backend::detect().unwrap(),
            &st("e", &["env"], 30),
            &wt,
            &env,
            &[],
            &Cancel::default(),
        )
        .await;
    assert_eq!(ex.status, StepStatus::Passed, "{:?}", ex.error);
    let mut got: Vec<&str> = ex.output.lines().collect();
    let mut want: Vec<String> = env.iter().map(|(k, v)| format!("{k}={v}")).collect();
    // Bubblewrap sets PWD from --chdir after clearing the inherited environment.
    #[cfg(target_os = "linux")]
    want.push(format!("PWD={}", wt.display()));
    got.sort();
    want.sort();
    assert_eq!(got, want);
    assert!(!ex.output.contains("s3cret"));
}

#[tokio::test]
async fn output_is_capped_with_a_marker_and_partial_output_survives_a_timeout() {
    if !sandboxed() {
        return;
    }
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = ProcessGateRunner::new(d.path());
    let wt = w.path().canonicalize().unwrap();
    let exec = |argv: &[&str], t| {
        let step = st("x", argv, t);
        let (r, wt) = (&r, wt.clone());
        let env = vec![("PATH".to_string(), std::env::var("PATH").unwrap())];
        async move {
            r.exec(
                Backend::detect().unwrap(),
                &step,
                &wt,
                &env,
                &[],
                &Cancel::default(),
            )
            .await
        }
    };
    let big = exec(&["head", "-c", "3000000", "/dev/zero"], 30).await;
    assert_eq!(big.status, StepStatus::Passed);
    assert!(big.output.len() < 2 * HALF + 100 && big.output.contains("bytes omitted"));
    let hung = exec(&["yes"], 1).await;
    assert!(hung.timed_out && hung.output.starts_with("y\ny\n"));
    assert!(hung.output.len() < 2 * HALF + 100);
}

#[tokio::test]
async fn semaphore_makes_the_third_gate_wait() {
    if !sandboxed() {
        return;
    }
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let r = ProcessGateRunner::new(d.path());
    let cfg = gate(vec![st("s", &["sleep", "1"], 30)], true);
    let (c, never) = (&cfg, Cancel::default());
    let t = Instant::now();
    let (a, b, c3) = tokio::join!(
        run_in(&r, c, w.path(), &never),
        run_in(&r, c, w.path(), &never),
        run_in(&r, c, w.path(), &never)
    );
    assert!([a, b, c3].iter().all(|g| g.result == GateOutcome::Passed));
    assert!(
        t.elapsed() >= Duration::from_millis(2000),
        "{:?}",
        t.elapsed()
    );
}

#[tokio::test]
async fn cancel_kills_the_whole_process_tree() {
    if !sandboxed() {
        return;
    }
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // git runs the alias through its own shell: the sleeper is a grandchild of the gate step.
    let step = st(
        "s",
        &["git", "-c", "alias.slow=!sleep 3; touch marker", "slow"],
        60,
    );
    let r = ProcessGateRunner::new(d.path());
    let cancel = Cancel::default();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        c2.cancel();
    });
    let t = Instant::now();
    let res = run_in(&r, &gate(vec![step], true), w.path(), &cancel).await;
    assert!(t.elapsed() < Duration::from_secs(3));
    assert_eq!(res.result, GateOutcome::Error);
    assert_eq!(res.error.as_deref(), Some("cancelled"));
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        !w.path().join("marker").exists(),
        "grandchild survived cancel"
    );
}

#[tokio::test]
async fn dependency_dirs_are_linked_read_only_and_removed_afterwards() {
    if !sandboxed() {
        return;
    }
    // The project must live outside the temp dir, which every sandboxed gate may write to.
    let outside = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let Ok(p) = tempfile::tempdir_in(&outside) else {
        eprintln!("skipped: {} is not writable", outside.display());
        return;
    };
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir(p.path().join("node_modules")).unwrap();
    std::fs::write(p.path().join("node_modules/dep.txt"), "x").unwrap();
    let cfg = gate(
        vec![
            st("read", &["cat", "node_modules/dep.txt"], 30),
            st("write", &["touch", "node_modules/new.txt"], 30),
        ],
        false,
    );
    let job = GateJob {
        cfg: &cfg,
        worktree: w.path(),
        project_id: "p",
        project_root: p.path(),
        label: "deps",
    };
    let res = ProcessGateRunner::new(d.path())
        .run(&job, &Cancel::default())
        .await;
    assert_eq!(res.steps[0].status, StepStatus::Passed, "{res:?}");
    assert_eq!(
        res.steps[1].status,
        StepStatus::Failed,
        "write through the link must fail"
    );
    assert!(!p.path().join("node_modules/new.txt").exists());
    assert!(w.path().join("node_modules").symlink_metadata().is_err());
}

fn installed(bin: &str) -> bool {
    let path = std::env::var("PATH").ok();
    let found = super::gate_env::program_exists(bin, path.as_deref(), Path::new("/"));
    if !found {
        eprintln!("skipped: {bin} not installed");
    }
    found
}

async fn smoke(data: &Path, wt: &Path, step: GateStep) -> GateResult {
    run(data, &gate(vec![step], true), wt).await
}

#[tokio::test]
async fn smoke_cargo_passes_fails_and_a_write_outside_the_roots_is_denied() {
    if !sandboxed() || !installed("cargo") {
        return;
    }
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir(w.path().join("src")).unwrap();
    std::fs::write(
        w.path().join("Cargo.toml"),
        "[package]\nname = \"smoke\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(w.path().join("src/lib.rs"), "pub fn f() -> u32 { 1 }\n").unwrap();
    let check = st("check", &["cargo", "check", "--offline"], 300);
    let ok = smoke(d.path(), w.path(), check.clone()).await;
    assert_eq!(ok.result, GateOutcome::Passed, "{ok:?}");
    assert!(
        d.path().join("gate-target/p").is_dir(),
        "per-project target dir"
    );
    assert!(!w.path().join("target").exists());
    std::fs::write(w.path().join("src/lib.rs"), "pub fn f() -> u32 { \"x\" }\n").unwrap();
    let bad = smoke(d.path(), w.path(), check).await;
    assert_eq!(bad.result, GateOutcome::Failed);
    assert!(bad.trace.unwrap().output.contains("mismatched types"));
    denied_write_control(d.path(), w.path()).await;
}

/// The same policy that let the toolchain run must refuse a write into `$HOME`.
async fn denied_write_control(data: &Path, wt: &Path) {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let target = Path::new(&home).join("anvil-gate-denied");
    let r = smoke(
        data,
        wt,
        st("deny", &["touch", &target.to_string_lossy()], 30),
    )
    .await;
    let created = target.exists();
    let _ = std::fs::remove_file(&target);
    assert!(!created && r.result == GateOutcome::Failed, "{r:?}");
}

#[tokio::test]
async fn smoke_go_vet_passes() {
    if !sandboxed() || !installed("go") {
        return;
    }
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(w.path().join("go.mod"), "module smoke\n\ngo 1.20\n").unwrap();
    std::fs::write(w.path().join("main.go"), "package main\n\nfunc main() {}\n").unwrap();
    let r = smoke(d.path(), w.path(), st("vet", &["go", "vet", "./..."], 300)).await;
    assert_eq!(r.result, GateOutcome::Passed, "{r:?}");
}

#[tokio::test]
async fn smoke_npm_lint_script_passes() {
    if !sandboxed() || !installed("npm") {
        return;
    }
    let (d, w) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(
        w.path().join("package.json"),
        r#"{"name":"smoke","version":"1.0.0","scripts":{"lint":"node -e \"process.exit(0)\""}}"#,
    )
    .unwrap();
    let r = smoke(d.path(), w.path(), st("lint", &["npm", "run", "lint"], 300)).await;
    assert_eq!(r.result, GateOutcome::Passed, "{r:?}");
}
