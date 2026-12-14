//! Device tier from memory, and the model catalog.
use std::path::Path;

use anvil_protocol::device::{DeviceSnapshot, Recommendation, Tier};
use serde::Deserialize;

/// Memory a model can use, in MiB: VRAM of a discrete GPU, three quarters of RAM when the GPU
/// shares it, half of RAM otherwise. Zero when nothing is known.
pub fn effective_model_mb(s: &DeviceSnapshot) -> u64 {
    match (&s.gpu, s.ram_total_mb) {
        (Some(g), _) if !g.unified => g.vram_total_mb,
        (Some(_), Some(ram)) => ram * 3 / 4,
        (None, Some(ram)) => ram / 2,
        _ => 0,
    }
}

pub fn tier_of(s: &DeviceSnapshot) -> Tier {
    match effective_model_mb(s) {
        ..8192 => Tier::Lite,
        8192..16384 => Tier::Standard,
        16384..40960 => Tier::Pro,
        _ => Tier::Max,
    }
}

#[derive(Debug, Clone, Deserialize)]
struct CatalogFile {
    #[serde(default)]
    model: Vec<Row>,
}

#[derive(Debug, Clone, Deserialize)]
struct Row {
    tier: Tier,
    model: String,
    approx_gb: f64,
    #[serde(default)]
    notes: String,
}

#[derive(Debug, Clone)]
pub struct Catalog {
    rows: Vec<Row>,
}

const BUILTIN: &str = include_str!("../../data/model-catalog.toml");

impl Catalog {
    pub fn builtin() -> Self {
        let file: CatalogFile = toml::from_str(BUILTIN).expect("built-in model catalog parses");
        Self { rows: file.model }
    }

    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let file: CatalogFile = toml::from_str(text)?;
        Ok(Self { rows: file.model })
    }

    /// `<data_dir>/model-catalog.toml` replaces the built-in rows when it parses; otherwise the
    /// built-in catalog is used and a warning is logged.
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("model-catalog.toml");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::builtin();
        };
        match Self::parse(&text) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(file = %path.display(), "ignoring unreadable model catalog: {e}");
                Self::builtin()
            }
        }
    }

    /// Rows at or below `tier`, best first (higher tier, then larger model).
    pub fn recommend(&self, tier: Tier) -> Vec<Recommendation> {
        let mut rows: Vec<&Row> = self.rows.iter().filter(|r| r.tier <= tier).collect();
        rows.sort_by(|a, b| {
            b.tier
                .cmp(&a.tier)
                .then(b.approx_gb.total_cmp(&a.approx_gb))
                .then(a.model.cmp(&b.model))
        });
        rows.into_iter()
            .map(|r| Recommendation {
                tier: r.tier,
                model: r.model.clone(),
                approx_gb: r.approx_gb,
                notes: r.notes.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_protocol::device::Gpu;

    fn ram(mb: u64) -> DeviceSnapshot {
        DeviceSnapshot {
            ram_total_mb: Some(mb),
            ..Default::default()
        }
    }

    fn gpu(name: &str, vram: u64, unified: bool, ram_mb: u64) -> DeviceSnapshot {
        DeviceSnapshot {
            ram_total_mb: Some(ram_mb),
            gpu: Some(Gpu {
                name: name.into(),
                vram_total_mb: vram,
                vram_free_mb: None,
                unified,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn acceptance_examples() {
        assert_eq!(tier_of(&ram(8 * 1024)), Tier::Lite);
        assert_eq!(
            tier_of(&gpu("Apple", 64 * 1024, true, 64 * 1024)),
            Tier::Max
        );
        assert_eq!(tier_of(&DeviceSnapshot::default()), Tier::Lite);
    }

    #[test]
    fn boundaries_on_effective_memory() {
        // No GPU: effective = ram / 2.
        for (eff, want) in [
            (8191, Tier::Lite),
            (8192, Tier::Standard),
            (16383, Tier::Standard),
            (16384, Tier::Pro),
            (40959, Tier::Pro),
            (40960, Tier::Max),
        ] {
            assert_eq!(tier_of(&ram(eff * 2)), want, "effective {eff}");
        }
        // Discrete GPU: VRAM decides, not RAM.
        assert_eq!(tier_of(&gpu("rtx", 24576, false, 8192)), Tier::Pro);
        assert_eq!(tier_of(&gpu("rtx", 4096, false, 131072)), Tier::Lite);
        // Unified: three quarters of RAM (24 GiB RAM -> 18 GiB -> pro).
        assert_eq!(tier_of(&gpu("m", 24576, true, 24576)), Tier::Pro);
    }

    #[test]
    fn recommendations_never_exceed_the_tier() {
        let c = Catalog::builtin();
        for tier in [Tier::Lite, Tier::Standard, Tier::Pro, Tier::Max] {
            let rec = c.recommend(tier);
            assert!(!rec.is_empty());
            assert!(rec.iter().all(|r| r.tier <= tier));
            assert_eq!(rec[0].tier, tier, "best first");
        }
        assert_eq!(c.recommend(Tier::Lite).len(), 1);
    }

    #[test]
    fn user_catalog_replaces_builtin_and_bad_one_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Catalog::load(dir.path()).recommend(Tier::Max).len(), 4);
        std::fs::write(
            dir.path().join("model-catalog.toml"),
            "[[model]]\ntier = \"lite\"\nmodel = \"mine\"\napprox_gb = 1.0\n",
        )
        .unwrap();
        let rec = Catalog::load(dir.path()).recommend(Tier::Max);
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].model, "mine");
        std::fs::write(dir.path().join("model-catalog.toml"), "[[model]\nbroken").unwrap();
        assert_eq!(Catalog::load(dir.path()).recommend(Tier::Max).len(), 4);
    }
}
