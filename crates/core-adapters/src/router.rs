//! Capability router: ranks engines for a task type from local history. Pure: it takes plain
//! data and a clock and never touches I/O (design section 8).
use anvil_broker::team::effective;
use anvil_protocol::{EngineHealth, HealthStatus, RankedEngine, TaskType, TeamRole};

const W_SUCCESS: f64 = 0.7;
const W_SPEED: f64 = 0.15;
const W_THRIFT: f64 = 0.15;
/// The role prior is worth this many pseudo-samples.
const PRIOR_WEIGHT: f64 = 4.0;
const SLOW_MS: f64 = 300_000.0;
const COST_CAP_USD: f64 = 1.0;
const PROBATION_FACTOR: f64 = 0.5;

/// Everything the router needs to know about one engine.
#[derive(Debug, Clone)]
pub struct RouteInput {
    pub engine_id: String,
    /// `None` for an engine outside the roster.
    pub role: Option<TeamRole>,
    /// Roster `enabled` flag (`true` for a non-roster engine).
    pub enabled: bool,
    pub installed: bool,
    pub health: EngineHealth,
    /// `capabilities.multimodal` from the manifest.
    pub multimodal: bool,
    /// Successes and failures for the task type in the last 30 days.
    pub done: u64,
    pub failed: u64,
    pub mean_latency_ms: f64,
    /// 0 or less means no cost data.
    pub mean_cost_usd: f64,
}

fn prior(role: Option<TeamRole>, task: TaskType) -> f64 {
    match role {
        Some(TeamRole::Lead) => 0.75,
        Some(TeamRole::Deputy) => 0.65,
        Some(TeamRole::Member) => 0.6,
        Some(TeamRole::Multimodal) if task == TaskType::Multimodal => 0.6,
        Some(TeamRole::Multimodal) => 0.4,
        None => 0.5,
    }
}

fn eligible(e: &RouteInput, task: TaskType, roster_only: bool, now: i64) -> bool {
    let status = effective(&e.health, now);
    e.enabled
        && e.installed
        && status != HealthStatus::Down
        && !(roster_only && e.role.is_none())
        && (task != TaskType::Multimodal || e.role == Some(TeamRole::Multimodal) || e.multimodal)
}

fn score_one(e: &RouteInput, task: TaskType, now: i64) -> RankedEngine {
    let p = prior(e.role, task);
    let n = e.done + e.failed;
    let success = (e.done as f64 + PRIOR_WEIGHT * p) / (n as f64 + PRIOR_WEIGHT);
    let has_cost = e.mean_cost_usd > 0.0;
    let speed = if n == 0 {
        0.5
    } else {
        1.0 - (e.mean_latency_ms / SLOW_MS).min(1.0)
    };
    let thrift = if has_cost {
        1.0 - (e.mean_cost_usd / COST_CAP_USD).min(1.0)
    } else {
        1.0
    };
    let mut score = W_SUCCESS * success + W_SPEED * speed + W_THRIFT * thrift;
    let mut reasons = Vec::new();
    reasons.push(if n > 0 {
        format!(
            "success {success:.2} ({}/{n} {} tasks)",
            e.done,
            task.as_str()
        )
    } else {
        let role = e.role.map_or("none", TeamRole::as_str);
        format!("success {success:.2} (prior {p:.2}, role {role})")
    });
    reasons.push(if n > 0 {
        format!(
            "speed {speed:.2} (mean {} ms)",
            e.mean_latency_ms.round() as u64
        )
    } else {
        "speed 0.50 (no data)".to_string()
    });
    reasons.push(if has_cost {
        format!("thrift {thrift:.2} (mean ${:.4})", e.mean_cost_usd)
    } else {
        "thrift 1.00 (no cost data)".to_string()
    });
    if effective(&e.health, now) == HealthStatus::Probation {
        score *= PROBATION_FACTOR;
        reasons.push("health probation x0.5".to_string());
    }
    RankedEngine {
        engine_id: e.engine_id.clone(),
        score: score.clamp(0.0, 1.0),
        reasons,
    }
}

/// Eligible engines, best first. Ties break by engine id, so the result is deterministic.
pub fn rank(
    task: TaskType,
    engines: &[RouteInput],
    roster_only: bool,
    now: i64,
) -> Vec<RankedEngine> {
    let mut out: Vec<RankedEngine> = engines
        .iter()
        .filter(|e| eligible(e, task, roster_only, now))
        .map(|e| score_one(e, task, now))
        .collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.engine_id.cmp(&b.engine_id))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000;

    fn eng(id: &str, role: Option<TeamRole>, done: u64, failed: u64) -> RouteInput {
        RouteInput {
            engine_id: id.into(),
            role,
            enabled: true,
            installed: true,
            health: EngineHealth::default(),
            multimodal: false,
            done,
            failed,
            mean_latency_ms: 0.0,
            mean_cost_usd: 0.0,
        }
    }

    #[test]
    fn nine_of_ten_beats_two_of_ten_with_the_exact_format() {
        let r = rank(
            TaskType::Test,
            &[
                eng("a", Some(TeamRole::Deputy), 2, 8),
                eng("b", Some(TeamRole::Deputy), 9, 1),
            ],
            true,
            NOW,
        );
        assert_eq!(r[0].engine_id, "b");
        assert_eq!(r[0].reasons[0], "success 0.83 (9/10 test tasks)");
    }

    #[test]
    fn golden_reasons_for_one_fixture() {
        let mut e = eng("x", Some(TeamRole::Lead), 3, 1);
        e.mean_latency_ms = 60_000.0;
        e.mean_cost_usd = 0.25;
        e.health = EngineHealth {
            status: HealthStatus::Down,
            cooldown_until: Some(NOW - 1),
            ..EngineHealth::default()
        };
        let r = rank(TaskType::Code, &[e], true, NOW);
        assert_eq!(
            r[0].reasons,
            vec![
                "success 0.75 (3/4 code tasks)",
                "speed 0.80 (mean 60000 ms)",
                "thrift 0.75 (mean $0.2500)",
                "health probation x0.5",
            ]
        );
        // (3 + 3) / 8 = 0.75; 0.7*0.75 + 0.15*0.8 + 0.15*0.75 = 0.7575; halved.
        assert!((r[0].score - 0.37875).abs() < 1e-9);
    }

    #[test]
    fn no_history_follows_the_role_prior() {
        let r = rank(
            TaskType::Other,
            &[
                eng("m", Some(TeamRole::Member), 0, 0),
                eng("l", Some(TeamRole::Lead), 0, 0),
            ],
            true,
            NOW,
        );
        assert_eq!(r[0].engine_id, "l");
        assert_eq!(r[0].reasons[0], "success 0.75 (prior 0.75, role lead)");
        assert_eq!(r[0].reasons[1], "speed 0.50 (no data)");
        assert_eq!(r[0].reasons[2], "thrift 1.00 (no cost data)");
    }

    #[test]
    fn one_lucky_sample_does_not_beat_a_strong_prior() {
        let mut lucky = eng("lucky", Some(TeamRole::Member), 1, 0);
        lucky.mean_latency_ms = 150_000.0; // speed 0.50, same as "no data"
        let r = rank(
            TaskType::Code,
            &[lucky, eng("lead", Some(TeamRole::Lead), 0, 0)],
            true,
            NOW,
        );
        assert_eq!(r[0].engine_id, "lead");
    }

    #[test]
    fn latency_and_cost_break_otherwise_equal_engines() {
        let mut slow = eng("a", Some(TeamRole::Member), 5, 5);
        slow.mean_latency_ms = 200_000.0;
        let mut fast = eng("b", Some(TeamRole::Member), 5, 5);
        fast.mean_latency_ms = 1_000.0;
        assert_eq!(
            rank(TaskType::Code, &[slow.clone(), fast.clone()], true, NOW)[0].engine_id,
            "b"
        );
        let mut dear = fast.clone();
        dear.engine_id = "c".into();
        dear.mean_cost_usd = 0.9;
        let r = rank(TaskType::Code, &[dear, fast], true, NOW);
        assert_eq!(r[0].engine_id, "b");
    }

    #[test]
    fn multimodal_tasks_need_the_role_or_the_capability() {
        let mut cap = eng("cap", Some(TeamRole::Member), 0, 0);
        cap.multimodal = true;
        let r = rank(
            TaskType::Multimodal,
            &[
                eng("plain", Some(TeamRole::Lead), 0, 0),
                cap,
                eng("role", Some(TeamRole::Multimodal), 0, 0),
            ],
            true,
            NOW,
        );
        let ids: Vec<_> = r.iter().map(|x| x.engine_id.as_str()).collect();
        assert_eq!(ids, ["cap", "role"]);
    }

    #[test]
    fn down_is_excluded_and_ineligible_engines_never_rank() {
        let mut down = eng("down", Some(TeamRole::Lead), 0, 0);
        down.health = EngineHealth {
            status: HealthStatus::Down,
            cooldown_until: Some(NOW + 100),
            ..EngineHealth::default()
        };
        let mut off = eng("off", Some(TeamRole::Lead), 0, 0);
        off.enabled = false;
        let mut gone = eng("gone", Some(TeamRole::Lead), 0, 0);
        gone.installed = false;
        assert!(rank(TaskType::Code, &[down, off, gone], true, NOW).is_empty());
    }

    #[test]
    fn roster_only_is_honored_and_ties_break_by_id() {
        let outsider = eng("z", None, 0, 0);
        assert!(rank(TaskType::Code, std::slice::from_ref(&outsider), true, NOW).is_empty());
        let r = rank(
            TaskType::Code,
            &[outsider, eng("y", None, 0, 0)],
            false,
            NOW,
        );
        assert_eq!(
            r.iter().map(|x| x.engine_id.as_str()).collect::<Vec<_>>(),
            ["y", "z"]
        );
        assert_eq!(r[0].reasons[0], "success 0.50 (prior 0.50, role none)");
    }

    #[test]
    fn scores_stay_in_range_and_runs_are_identical() {
        let mut worst = eng("w", Some(TeamRole::Member), 0, 1000);
        worst.mean_latency_ms = 9e9;
        worst.mean_cost_usd = 1e9;
        let mut best = eng("b", Some(TeamRole::Lead), 1000, 0);
        best.mean_latency_ms = 0.0;
        let input = [worst, best];
        let a = rank(TaskType::Code, &input, true, NOW);
        assert_eq!(a, rank(TaskType::Code, &input, true, NOW));
        assert!(a.iter().all(|r| (0.0..=1.0).contains(&r.score)));
    }

    #[test]
    fn sources_contain_no_network_symbols() {
        // Needles are assembled so that this file does not contain them literally.
        let needles = [
            ["req", "west"],
            ["hy", "per"],
            ["std::", "net"],
            ["tokio::", "net"],
            ["Tcp", "Stream"],
            ["Udp", "Socket"],
        ]
        .map(|p| p.concat());
        for src in [include_str!("router.rs"), include_str!("task_type.rs")] {
            for n in &needles {
                assert!(!src.contains(n.as_str()), "found {n}");
            }
        }
    }
}
