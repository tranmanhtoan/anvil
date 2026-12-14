//! The model fallback chain and the device-wide selection state.
//!
//! A downgrade is immediate and never moves to a lower index. An upgrade needs the better entry
//! to hold continuously for `hold_s` and a new Task Wave, so a long conversation keeps one model.
use anvil_protocol::device::{ChainEntry, DeviceSnapshot};

pub const MAX_CHAIN: usize = 8;

/// 1-8 entries, unique non-empty models of at most 128 chars, no condition on the last entry.
pub fn validate_chain(chain: &[ChainEntry]) -> Result<(), String> {
    if chain.is_empty() {
        return Err("the chain needs at least one model".into());
    }
    if chain.len() > MAX_CHAIN {
        return Err(format!("the chain can have at most {MAX_CHAIN} models"));
    }
    let mut seen = std::collections::HashSet::new();
    for e in chain {
        if e.model.is_empty() || e.model.chars().count() > 128 {
            return Err("each model name must be 1-128 characters".into());
        }
        if !seen.insert(e.model.as_str()) {
            return Err(format!("model '{}' appears more than once", e.model));
        }
        if e.min_battery_pct.is_some_and(|p| p > 100) {
            return Err("min_battery_pct must be between 0 and 100".into());
        }
    }
    if chain.last().is_some_and(ChainEntry::has_condition) {
        return Err("the last model must have no conditions so one is always selectable".into());
    }
    Ok(())
}

/// Unknown data never blocks an entry. The battery limit applies only while discharging.
fn holds(e: &ChainEntry, s: &DeviceSnapshot) -> bool {
    if let (Some(min), Some(b)) = (e.min_battery_pct, s.battery) {
        if !b.charging && b.percent < min {
            return false;
        }
    }
    if let (Some(max), Some(t)) = (e.max_thermal, s.thermal) {
        if t > max {
            return false;
        }
    }
    if let Some(min) = e.min_free_mem_mb {
        let free = match &s.gpu {
            Some(g) if !g.unified => g.vram_free_mb,
            _ => s.ram_available_mb,
        };
        if free.is_some_and(|f| f < min) {
            return false;
        }
    }
    true
}

fn best_index(chain: &[ChainEntry], s: &DeviceSnapshot) -> usize {
    chain
        .iter()
        .position(|e| holds(e, s))
        .unwrap_or(chain.len().saturating_sub(1))
}

#[derive(Debug, Clone, Default)]
pub struct SelState {
    pub current_index: usize,
    pub upgrade_candidate: Option<usize>,
    pub upgrade_ok_since: Option<i64>,
    /// Why the current model was chosen (the last change), for `model_switch` events.
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub model: String,
    pub reason: String,
    /// The device-wide choice moved during this call.
    pub changed: bool,
}

fn in_range(st: &mut SelState, chain: &[ChainEntry]) {
    if st.current_index >= chain.len() {
        *st = SelState::default();
    }
}

/// Tracks whether a better entry than the current one holds, and since when.
pub fn observe(st: &mut SelState, snapshot: &DeviceSnapshot, chain: &[ChainEntry], now: i64) {
    if chain.is_empty() {
        return;
    }
    in_range(st, chain);
    let best = best_index(chain, snapshot);
    if best < st.current_index {
        if st.upgrade_candidate != Some(best) {
            st.upgrade_candidate = Some(best);
            st.upgrade_ok_since = Some(now);
        }
    } else {
        st.upgrade_candidate = None;
        st.upgrade_ok_since = None;
    }
}

/// Picks the model for a turn. `chain` must be valid (see [`validate_chain`]).
pub fn select(
    st: &mut SelState,
    snapshot: &DeviceSnapshot,
    chain: &[ChainEntry],
    hold_s: u32,
    now: i64,
    new_wave: bool,
) -> Selection {
    in_range(st, chain);
    observe(st, snapshot, chain, now);
    let before = st.current_index;
    if !holds(&chain[st.current_index], snapshot) {
        let next = (st.current_index + 1..chain.len())
            .find(|&i| holds(&chain[i], snapshot))
            .unwrap_or(chain.len() - 1);
        st.current_index = next;
        st.reason = format!(
            "downgrade: conditions for '{}' no longer hold",
            chain[before].model
        );
        // The hold for any better entry starts over after a downgrade.
        let best = best_index(chain, snapshot);
        if best < st.current_index {
            st.upgrade_candidate = Some(best);
            st.upgrade_ok_since = Some(now);
        } else {
            st.upgrade_candidate = None;
            st.upgrade_ok_since = None;
        }
    } else if let (true, Some(cand), Some(since)) =
        (new_wave, st.upgrade_candidate, st.upgrade_ok_since)
    {
        if now - since >= i64::from(hold_s) {
            st.current_index = cand;
            st.upgrade_candidate = None;
            st.upgrade_ok_since = None;
            st.reason = format!("upgrade: '{}' held for {hold_s}s", chain[cand].model);
        }
    }
    Selection {
        model: chain[st.current_index].model.clone(),
        reason: st.reason.clone(),
        changed: st.current_index != before,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_protocol::device::{Battery, Thermal};

    fn entry(model: &str) -> ChainEntry {
        ChainEntry {
            model: model.into(),
            min_battery_pct: None,
            max_thermal: None,
            min_free_mem_mb: None,
        }
    }

    fn big_small() -> Vec<ChainEntry> {
        let mut big = entry("big");
        big.min_battery_pct = Some(20);
        vec![big, entry("small")]
    }

    fn batt(percent: u8, charging: bool) -> DeviceSnapshot {
        DeviceSnapshot {
            battery: Some(Battery { percent, charging }),
            ..Default::default()
        }
    }

    #[test]
    fn validation_rules() {
        assert!(validate_chain(&big_small()).is_ok());
        assert!(validate_chain(&[]).is_err());
        let mut conditional_last = big_small();
        conditional_last[1].max_thermal = Some(Thermal::Fair);
        assert!(validate_chain(&conditional_last).is_err());
        let too_many: Vec<_> = (0..9).map(|i| entry(&format!("m{i}"))).collect();
        assert!(validate_chain(&too_many).is_err());
        assert!(validate_chain(&[entry("a"), entry("a")]).is_err());
        assert!(validate_chain(&[entry("")]).is_err());
        assert!(validate_chain(&[entry(&"x".repeat(129))]).is_err());
        let mut bad_pct = big_small();
        bad_pct[0].min_battery_pct = Some(101);
        assert!(validate_chain(&bad_pct).is_err());
    }

    #[test]
    fn low_battery_selects_small() {
        let mut st = SelState::default();
        let s = select(&mut st, &batt(15, false), &big_small(), 120, 0, true);
        assert_eq!(s.model, "small");
        assert!(s.changed);
    }

    #[test]
    fn upgrade_needs_hold_and_new_wave_and_flap_restarts() {
        let chain = big_small();
        let mut st = SelState::default();
        let t0 = 1000;
        assert_eq!(
            select(&mut st, &batt(15, false), &chain, 120, t0 - 10, false).model,
            "small"
        );
        observe(&mut st, &batt(80, true), &chain, t0);
        observe(&mut st, &batt(80, true), &chain, t0 + 120);
        // A brand-new session on the same device upgrades at once: state is device-wide.
        let up = select(&mut st, &batt(80, true), &chain, 120, t0 + 120, true);
        assert_eq!((up.model.as_str(), up.changed), ("big", true));
        assert!(up.reason.starts_with("upgrade"));

        // Fresh state: too early, no wave, and a flap.
        let mut st = SelState::default();
        select(&mut st, &batt(15, false), &chain, 120, t0 - 10, false);
        observe(&mut st, &batt(80, true), &chain, t0);
        assert_eq!(
            select(&mut st, &batt(80, true), &chain, 120, t0 + 60, true).model,
            "small"
        );
        assert_eq!(
            select(&mut st, &batt(80, true), &chain, 120, t0 + 120, false).model,
            "small"
        );
        observe(&mut st, &batt(15, false), &chain, t0 + 90);
        // Hold restarted at t0+130 by the next good observation, so t0+120+... is too early.
        observe(&mut st, &batt(80, true), &chain, t0 + 130);
        assert_eq!(
            select(&mut st, &batt(80, true), &chain, 120, t0 + 200, true).model,
            "small"
        );
        assert_eq!(
            select(&mut st, &batt(80, true), &chain, 120, t0 + 250, true).model,
            "big"
        );
    }

    #[test]
    fn zero_hold_upgrades_at_the_wave_boundary_and_downgrade_needs_no_wave() {
        let chain = big_small();
        let mut st = SelState::default();
        assert_eq!(
            select(&mut st, &batt(80, true), &chain, 0, 5, false).model,
            "big"
        );
        assert_eq!(
            select(&mut st, &batt(10, false), &chain, 0, 6, false).model,
            "small"
        );
        assert_eq!(
            select(&mut st, &batt(80, true), &chain, 0, 7, false).model,
            "small"
        );
        assert_eq!(
            select(&mut st, &batt(80, true), &chain, 0, 7, true).model,
            "big"
        );
    }

    #[test]
    fn unknown_data_never_blocks_and_charging_ignores_battery_limit() {
        let chain = big_small();
        let mut st = SelState::default();
        assert_eq!(
            select(&mut st, &DeviceSnapshot::default(), &chain, 0, 0, true).model,
            "big"
        );
        let mut st = SelState::default();
        assert_eq!(
            select(&mut st, &batt(5, true), &chain, 0, 0, true).model,
            "big"
        );
    }

    #[test]
    fn thermal_ordering_and_free_memory() {
        let mut hot = entry("cool-only");
        hot.max_thermal = Some(Thermal::Fair);
        let chain = vec![hot, entry("any")];
        let serious = DeviceSnapshot {
            thermal: Some(Thermal::Serious),
            ..Default::default()
        };
        let mut st = SelState::default();
        assert_eq!(select(&mut st, &serious, &chain, 0, 0, true).model, "any");
        let mut st = SelState::default();
        let fair = DeviceSnapshot {
            thermal: Some(Thermal::Fair),
            ..Default::default()
        };
        assert_eq!(
            select(&mut st, &fair, &chain, 0, 0, true).model,
            "cool-only"
        );

        let mut big = entry("needs-mem");
        big.min_free_mem_mb = Some(4096);
        let chain = vec![big, entry("any")];
        let low = DeviceSnapshot {
            ram_available_mb: Some(1000),
            ..Default::default()
        };
        let mut st = SelState::default();
        assert_eq!(select(&mut st, &low, &chain, 0, 0, true).model, "any");
    }

    #[test]
    fn downgrade_never_acts_as_an_upgrade() {
        let mut a = entry("A");
        a.min_battery_pct = Some(50);
        let mut b = entry("B");
        b.max_thermal = Some(Thermal::Fair);
        let chain = vec![a, b, entry("C")];
        let mut st = SelState {
            current_index: 1,
            ..Default::default()
        };
        let snap = DeviceSnapshot {
            battery: Some(Battery {
                percent: 60,
                charging: false,
            }),
            thermal: Some(Thermal::Serious),
            ..Default::default()
        };
        let s = select(&mut st, &snap, &chain, 120, 500, true);
        assert_eq!(s.model, "C");
        assert_eq!(st.upgrade_candidate, Some(0));
        assert_eq!(st.upgrade_ok_since, Some(500));
        // Same call with the hold already elapsed in an old candidate would still restart it.
        st.upgrade_ok_since = Some(0);
        st.current_index = 1;
        let s = select(&mut st, &snap, &chain, 120, 600, true);
        assert_eq!(s.model, "C");
        assert_eq!(st.upgrade_ok_since, Some(600));
    }

    #[test]
    fn stale_index_after_a_shorter_chain_resets() {
        let mut st = SelState {
            current_index: 5,
            ..Default::default()
        };
        let s = select(
            &mut st,
            &DeviceSnapshot::default(),
            &big_small(),
            0,
            0,
            true,
        );
        assert_eq!(s.model, "big");
    }
}
