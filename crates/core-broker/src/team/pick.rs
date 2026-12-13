use anvil_protocol::{EngineHealth, HealthStatus, TaskType, TeamRole};

use super::health::effective;

/// A roster engine as the failover chooser sees it.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub engine_id: String,
    pub vendor: String,
    pub role: TeamRole,
    pub enabled: bool,
    pub priority: i64,
    pub installed: bool,
    /// `transport == builtin_local`: a local runtime that uses no vendor account.
    pub is_local: bool,
    pub health: EngineHealth,
}

/// Engines and vendors already used on this failover chain; the failing engine is the last
/// element of both lists.
#[derive(Debug, Clone, Default)]
pub struct Tried {
    pub engines: Vec<String>,
    pub vendors: Vec<String>,
    /// Whether the failing engine is a local runtime.
    pub failing_is_local: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FailoverSettings {
    pub allow_local_to_cloud: bool,
}

fn role_rank(role: TeamRole) -> u8 {
    match role {
        TeamRole::Deputy => 0,
        TeamRole::Lead => 1,
        TeamRole::Member => 2,
        TeamRole::Multimodal => 3,
    }
}

/// Picks the deputy to take over a failed turn, or `None` when nobody is eligible. Only roster
/// engines are candidates (the caller builds the list from the roster).
pub fn pick_failover(
    candidates: &[Candidate],
    tried: &Tried,
    task: TaskType,
    settings: &FailoverSettings,
    now: i64,
) -> Option<String> {
    candidates
        .iter()
        .filter(|c| c.enabled && c.installed)
        .filter(|c| !tried.engines.contains(&c.engine_id))
        .filter(|c| !tried.vendors.contains(&c.vendor) || (c.is_local && tried.failing_is_local))
        .filter(|c| effective(&c.health, now) != HealthStatus::Down)
        .filter(|c| c.role != TeamRole::Multimodal || task == TaskType::Multimodal)
        .filter(|c| !tried.failing_is_local || settings.allow_local_to_cloud || c.is_local)
        .min_by(|a, b| {
            (role_rank(a.role), a.priority, &a.engine_id).cmp(&(
                role_rank(b.role),
                b.priority,
                &b.engine_id,
            ))
        })
        .map(|c| c.engine_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1000;

    fn cand(id: &str, vendor: &str, role: TeamRole) -> Candidate {
        Candidate {
            engine_id: id.into(),
            vendor: vendor.into(),
            role,
            enabled: true,
            priority: 100,
            installed: true,
            is_local: false,
            health: EngineHealth::default(),
        }
    }

    fn tried(engine: &str, vendor: &str) -> Tried {
        Tried {
            engines: vec![engine.into()],
            vendors: vec![vendor.into()],
            failing_is_local: false,
        }
    }

    fn pick(cands: &[Candidate], t: &Tried, task: TaskType) -> Option<String> {
        pick_failover(cands, t, task, &FailoverSettings::default(), NOW)
    }

    #[test]
    fn same_vendor_and_tried_engines_are_excluded() {
        let cands = [
            cand("a", "v1", TeamRole::Lead),
            cand("a2", "v1", TeamRole::Deputy),
            cand("b", "v2", TeamRole::Deputy),
        ];
        assert_eq!(
            pick(&cands, &tried("a", "v1"), TaskType::Code).as_deref(),
            Some("b")
        );
        // a -> b chain: neither a nor b nor their vendors come back.
        let chain = Tried {
            engines: vec!["a".into(), "b".into()],
            vendors: vec!["v1".into(), "v2".into()],
            failing_is_local: false,
        };
        assert_eq!(pick(&cands, &chain, TaskType::Code), None);
        let only_same = [
            cand("a", "v1", TeamRole::Lead),
            cand("a2", "v1", TeamRole::Deputy),
        ];
        assert_eq!(pick(&only_same, &tried("a", "v1"), TaskType::Code), None);
    }

    #[test]
    fn two_local_engines_may_share_a_vendor() {
        let mut l1 = cand("local-1", "local", TeamRole::Lead);
        let mut l2 = cand("local-2", "local", TeamRole::Deputy);
        l1.is_local = true;
        l2.is_local = true;
        let t = Tried {
            engines: vec!["local-1".into()],
            vendors: vec!["local".into()],
            failing_is_local: true,
        };
        assert_eq!(
            pick(&[l1, l2], &t, TaskType::Code).as_deref(),
            Some("local-2")
        );
    }

    #[test]
    fn disabled_missing_and_down_engines_are_skipped_but_probation_is_allowed() {
        let mut disabled = cand("d", "v2", TeamRole::Deputy);
        disabled.enabled = false;
        let mut missing = cand("m", "v3", TeamRole::Deputy);
        missing.installed = false;
        let mut down = cand("x", "v4", TeamRole::Deputy);
        down.health = EngineHealth {
            status: HealthStatus::Down,
            cooldown_until: Some(NOW + 100),
            ..Default::default()
        };
        let mut probation = cand("p", "v5", TeamRole::Member);
        probation.health = EngineHealth {
            status: HealthStatus::Down,
            cooldown_until: Some(NOW - 1),
            ..Default::default()
        };
        let cands = [disabled, missing, down, probation];
        assert_eq!(
            pick(&cands, &tried("a", "v1"), TaskType::Code).as_deref(),
            Some("p")
        );
    }

    #[test]
    fn order_is_role_then_priority_then_id() {
        let mut m = cand("m", "v2", TeamRole::Member);
        m.priority = 1;
        let lead = cand("l", "v3", TeamRole::Lead);
        let mut dep_b = cand("b", "v4", TeamRole::Deputy);
        let mut dep_a = cand("a", "v5", TeamRole::Deputy);
        dep_b.priority = 50;
        dep_a.priority = 50;
        let t = tried("z", "vz");
        assert_eq!(
            pick(
                &[m.clone(), lead.clone(), dep_b.clone(), dep_a.clone()],
                &t,
                TaskType::Code
            )
            .as_deref(),
            Some("a")
        );
        assert_eq!(
            pick(&[m.clone(), lead.clone()], &t, TaskType::Code).as_deref(),
            Some("l")
        );
        assert_eq!(pick(&[m], &t, TaskType::Code).as_deref(), Some("m"));
        dep_a.priority = 60;
        assert_eq!(
            pick(&[dep_a, dep_b], &t, TaskType::Code).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn multimodal_role_only_for_multimodal_tasks() {
        let mm = cand("mm", "v2", TeamRole::Multimodal);
        let t = tried("a", "v1");
        assert_eq!(pick(std::slice::from_ref(&mm), &t, TaskType::Code), None);
        assert_eq!(pick(&[mm], &t, TaskType::Multimodal).as_deref(), Some("mm"));
    }

    #[test]
    fn empty_roster_gives_none() {
        assert_eq!(pick(&[], &tried("a", "v1"), TaskType::Code), None);
    }

    #[test]
    fn a_failing_local_engine_never_picks_cloud_unless_allowed() {
        let mut local = cand("loc", "local", TeamRole::Deputy);
        local.is_local = true;
        let cloud = cand("cl", "aws", TeamRole::Deputy);
        let t = Tried {
            engines: vec!["x".into()],
            vendors: vec!["x-vendor".into()],
            failing_is_local: true,
        };
        let only_cloud = [cloud.clone()];
        assert_eq!(pick(&only_cloud, &t, TaskType::Code), None);
        let allow = FailoverSettings {
            allow_local_to_cloud: true,
        };
        assert_eq!(
            pick_failover(&only_cloud, &t, TaskType::Code, &allow, NOW).as_deref(),
            Some("cl")
        );
        assert_eq!(
            pick(&[cloud, local], &t, TaskType::Code).as_deref(),
            Some("loc")
        );
    }
}
