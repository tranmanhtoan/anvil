//! Wire types for device tiering: what the machine can run, and the model fallback chain.
use serde::{Deserialize, Serialize};

/// A discrete GPU, or the unified memory of Apple Silicon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    pub vram_total_mb: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_free_mb: Option<u64>,
    /// Shares system RAM (Apple Silicon).
    pub unified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

/// Ordered from coolest to hottest, so `Serious > Fair`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
}

/// Every field may be unknown; unknown data never blocks a model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSnapshot {
    pub ram_total_mb: Option<u64>,
    pub ram_available_mb: Option<u64>,
    pub gpu: Option<Gpu>,
    pub battery: Option<Battery>,
    pub thermal: Option<Thermal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Lite,
    Standard,
    Pro,
    Max,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lite => "lite",
            Self::Standard => "standard",
            Self::Pro => "pro",
            Self::Max => "max",
        }
    }
}

/// One model in the fallback chain, with the conditions under which it may be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainEntry {
    pub model: String,
    /// Applies only while the battery is known and discharging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_battery_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_thermal: Option<Thermal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_free_mem_mb: Option<u64>,
}

impl ChainEntry {
    pub fn has_condition(&self) -> bool {
        self.min_battery_pct.is_some()
            || self.max_thermal.is_some()
            || self.min_free_mem_mb.is_some()
    }
}

/// A catalog row suggested for this device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    pub tier: Tier,
    pub model: String,
    pub approx_gb: f64,
    #[serde(default)]
    pub notes: String,
}

/// `GET /v1/device`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceView {
    pub snapshot: DeviceSnapshot,
    pub tier: Tier,
    pub recommended: Vec<Recommendation>,
    pub chain: Option<Vec<ChainEntry>>,
    /// False when the probe could not read anything at all.
    pub probe_ok: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_orders_by_heat_and_chain_rejects_unknown_keys() {
        assert!(Thermal::Serious > Thermal::Fair);
        assert!(Tier::Max > Tier::Lite);
        let e: ChainEntry = serde_json::from_str(r#"{"model":"a","max_thermal":"fair"}"#).unwrap();
        assert_eq!(e.max_thermal, Some(Thermal::Fair));
        assert!(serde_json::from_str::<ChainEntry>(r#"{"model":"a","bogus":1}"#).is_err());
    }
}
