//! Installed Brain Packs, their per-skill toggles and the trusted signing keys.
use rusqlite::{OptionalExtension, params};

use crate::{Store, StoreError, StoreResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackRow {
    pub name: String,
    pub version: String,
    pub signer_fingerprint: String,
    pub manifest_sha256: String,
    pub install_path: String,
    pub installed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey {
    pub fingerprint: String,
    pub public_key_b64: String,
    pub label: String,
    pub added_at: i64,
}

/// `(path, start_line, end_line, text)` of one exported chunk.
pub type HumanChunk = (String, u32, u32, String);

/// A skill toggle row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillToggle {
    pub pack_name: String,
    pub pack_version: String,
    pub skill: String,
    pub enabled: bool,
}

fn pack_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PackRow> {
    Ok(PackRow {
        name: r.get(0)?,
        version: r.get(1)?,
        signer_fingerprint: r.get(2)?,
        manifest_sha256: r.get(3)?,
        install_path: r.get(4)?,
        installed_at: r.get(5)?,
    })
}

const PACK_COLS: &str =
    "name, version, signer_fingerprint, manifest_sha256, install_path, installed_at";

impl Store {
    /// One transaction: the trusted key (when the import carried `--trust`), the pack row and one
    /// toggle per skill. `before_commit` runs after the inserts and before the commit (the daemon
    /// renames the staging directory there); an error rolls everything back.
    pub fn install_pack_tx(
        &self,
        pending_trust: Option<&TrustedKey>,
        pack: &PackRow,
        skills: &[(String, bool)],
        before_commit: impl FnOnce() -> Result<(), String>,
    ) -> StoreResult<()> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            if let Some(k) = pending_trust {
                tx.execute(
                    "INSERT OR IGNORE INTO trusted_keys (fingerprint, public_key_b64, label, added_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![k.fingerprint, k.public_key_b64, k.label, k.added_at],
                )?;
            }
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM brain_packs WHERE name = ?1 AND version = ?2)",
                params![pack.name, pack.version],
                |r| r.get(0),
            )?;
            if exists {
                return Err(StoreError::Conflict(format!(
                    "pack {} {} is already installed",
                    pack.name, pack.version
                )));
            }
            tx.execute(
                &format!("INSERT INTO brain_packs ({PACK_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"),
                params![
                    pack.name,
                    pack.version,
                    pack.signer_fingerprint,
                    pack.manifest_sha256,
                    pack.install_path,
                    pack.installed_at
                ],
            )?;
            for (skill, enabled) in skills {
                tx.execute(
                    "INSERT INTO pack_skills (pack_name, pack_version, skill, enabled) VALUES (?1, ?2, ?3, ?4)",
                    params![pack.name, pack.version, skill, *enabled as i64],
                )?;
            }
            before_commit().map_err(StoreError::Invalid)?;
            tx.commit()?;
            Ok(())
        })
    }

    pub fn get_pack(&self, name: &str, version: &str) -> StoreResult<PackRow> {
        self.with_conn(|c| {
            c.query_row(
                &format!("SELECT {PACK_COLS} FROM brain_packs WHERE name = ?1 AND version = ?2"),
                params![name, version],
                pack_from_row,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("pack {name} {version}")))
        })
    }

    pub fn list_packs(&self) -> StoreResult<Vec<PackRow>> {
        self.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {PACK_COLS} FROM brain_packs ORDER BY name, version"
            ))?;
            Ok(st
                .query_map([], pack_from_row)?
                .collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// Removes the pack row; its skill toggles go with it (`ON DELETE CASCADE`).
    pub fn delete_pack(&self, name: &str, version: &str) -> StoreResult<()> {
        let n = self.with_conn(|c| {
            Ok(c.execute(
                "DELETE FROM brain_packs WHERE name = ?1 AND version = ?2",
                params![name, version],
            )?)
        })?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("pack {name} {version}")));
        }
        Ok(())
    }

    pub fn list_skill_toggles(&self, name: &str, version: &str) -> StoreResult<Vec<SkillToggle>> {
        self.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT pack_name, pack_version, skill, enabled FROM pack_skills
                 WHERE pack_name = ?1 AND pack_version = ?2 ORDER BY skill",
            )?;
            Ok(st
                .query_map(params![name, version], toggle_from_row)?
                .collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// Every enabled skill of every installed pack, ordered by pack, version and skill.
    pub fn enabled_skill_toggles(&self) -> StoreResult<Vec<SkillToggle>> {
        self.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT pack_name, pack_version, skill, enabled FROM pack_skills
                 WHERE enabled = 1 ORDER BY pack_name, pack_version, skill",
            )?;
            Ok(st
                .query_map([], toggle_from_row)?
                .collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub fn set_skill_enabled(
        &self,
        name: &str,
        version: &str,
        skill: &str,
        enabled: bool,
    ) -> StoreResult<()> {
        let n = self.with_conn(|c| {
            Ok(c.execute(
                "UPDATE pack_skills SET enabled = ?4
                 WHERE pack_name = ?1 AND pack_version = ?2 AND skill = ?3",
                params![name, version, skill, enabled as i64],
            )?)
        })?;
        if n == 0 {
            return Err(StoreError::NotFound(format!(
                "skill {skill} in pack {name} {version}"
            )));
        }
        Ok(())
    }

    /// Human-authored, kept chunks of the project's newest `done` index run, as
    /// `(path, start_line, end_line, text)`. `None` when the project has no finished run.
    pub fn human_chunks_of_latest_run(
        &self,
        project_id: &str,
    ) -> StoreResult<Option<Vec<HumanChunk>>> {
        self.with_conn(|c| {
            let run: Option<String> = c
                .query_row(
                    "SELECT id FROM knowledge_runs WHERE project_id = ?1 AND state = 'done'
                     ORDER BY started_at DESC, rowid DESC LIMIT 1",
                    params![project_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(run) = run else {
                return Ok(None);
            };
            let mut st = c.prepare(
                "SELECT path, start_line, end_line, text FROM knowledge_chunks
                 WHERE run_id = ?1 AND outcome = 'kept' AND provenance = 'human' AND text IS NOT NULL
                 ORDER BY id",
            )?;
            let rows = st
                .query_map(params![run], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(rows))
        })
    }

    pub fn add_trusted_key(&self, key: &TrustedKey) -> StoreResult<()> {
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO trusted_keys (fingerprint, public_key_b64, label, added_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![key.fingerprint, key.public_key_b64, key.label, key.added_at],
            )
            .map_err(|e| match e {
                rusqlite::Error::SqliteFailure(f, _)
                    if f.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    StoreError::Conflict(format!("key {} is already trusted", key.fingerprint))
                }
                other => other.into(),
            })?;
            Ok(())
        })
    }

    pub fn list_trusted_keys(&self) -> StoreResult<Vec<TrustedKey>> {
        self.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT fingerprint, public_key_b64, label, added_at FROM trusted_keys ORDER BY added_at, fingerprint",
            )?;
            Ok(st
                .query_map([], |r| {
                    Ok(TrustedKey {
                        fingerprint: r.get(0)?,
                        public_key_b64: r.get(1)?,
                        label: r.get(2)?,
                        added_at: r.get(3)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub fn is_trusted(&self, fingerprint: &str) -> StoreResult<bool> {
        self.with_conn(|c| {
            Ok(c.query_row(
                "SELECT EXISTS(SELECT 1 FROM trusted_keys WHERE fingerprint = ?1)",
                params![fingerprint],
                |r| r.get(0),
            )?)
        })
    }

    pub fn remove_trusted_key(&self, fingerprint: &str) -> StoreResult<()> {
        let n = self.with_conn(|c| {
            Ok(c.execute(
                "DELETE FROM trusted_keys WHERE fingerprint = ?1",
                params![fingerprint],
            )?)
        })?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("trusted key {fingerprint}")));
        }
        Ok(())
    }
}

fn toggle_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SkillToggle> {
    Ok(SkillToggle {
        pack_name: r.get(0)?,
        pack_version: r.get(1)?,
        skill: r.get(2)?,
        enabled: r.get::<_, i64>(3)? != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(name: &str, version: &str) -> PackRow {
        PackRow {
            name: name.into(),
            version: version.into(),
            signer_fingerprint: "fp".into(),
            manifest_sha256: "m".into(),
            install_path: "/p".into(),
            installed_at: 1,
        }
    }

    fn key(fp: &str) -> TrustedKey {
        TrustedKey {
            fingerprint: fp.into(),
            public_key_b64: "k".into(),
            label: "l".into(),
            added_at: 5,
        }
    }

    fn skills() -> Vec<(String, bool)> {
        vec![("a".into(), true), ("b".into(), false)]
    }

    #[test]
    fn install_inserts_pack_skills_and_trust_together() {
        let s = Store::open_in_memory().unwrap();
        s.install_pack_tx(Some(&key("f1")), &pack("p", "1.0.0"), &skills(), || Ok(()))
            .unwrap();
        assert_eq!(s.get_pack("p", "1.0.0").unwrap().signer_fingerprint, "fp");
        let t = s.list_skill_toggles("p", "1.0.0").unwrap();
        assert_eq!(
            t.iter().map(|x| x.enabled).collect::<Vec<_>>(),
            [true, false]
        );
        assert!(s.is_trusted("f1").unwrap());
        assert_eq!(s.list_packs().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_install_leaves_trusted_keys_unchanged() {
        let s = Store::open_in_memory().unwrap();
        s.install_pack_tx(None, &pack("p", "1.0.0"), &skills(), || Ok(()))
            .unwrap();
        let dup = s.install_pack_tx(Some(&key("f1")), &pack("p", "1.0.0"), &skills(), || Ok(()));
        assert!(matches!(dup, Err(StoreError::Conflict(_))));
        assert!(s.list_trusted_keys().unwrap().is_empty());
        let hook = s.install_pack_tx(Some(&key("f2")), &pack("q", "1.0.0"), &skills(), || {
            Err("rename failed".into())
        });
        assert!(hook.is_err());
        assert!(s.list_trusted_keys().unwrap().is_empty());
        assert!(matches!(
            s.get_pack("q", "1.0.0"),
            Err(StoreError::NotFound(_))
        ));
        assert!(s.list_skill_toggles("q", "1.0.0").unwrap().is_empty());
    }

    #[test]
    fn toggles_persist_and_unknowns_are_not_found() {
        let s = Store::open_in_memory().unwrap();
        s.install_pack_tx(None, &pack("p", "1.0.0"), &skills(), || Ok(()))
            .unwrap();
        s.set_skill_enabled("p", "1.0.0", "b", true).unwrap();
        assert_eq!(s.enabled_skill_toggles().unwrap().len(), 2);
        s.set_skill_enabled("p", "1.0.0", "a", false).unwrap();
        let on = s.enabled_skill_toggles().unwrap();
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].skill, "b");
        assert!(matches!(
            s.set_skill_enabled("p", "1.0.0", "zz", true),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            s.set_skill_enabled("nope", "1.0.0", "a", true),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn deleting_a_pack_cascades_its_skills() {
        let s = Store::open_in_memory().unwrap();
        s.install_pack_tx(None, &pack("p", "1.0.0"), &skills(), || Ok(()))
            .unwrap();
        s.delete_pack("p", "1.0.0").unwrap();
        assert!(s.list_skill_toggles("p", "1.0.0").unwrap().is_empty());
        assert!(matches!(
            s.delete_pack("p", "1.0.0"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn trust_add_list_remove() {
        let s = Store::open_in_memory().unwrap();
        s.add_trusted_key(&key("f1")).unwrap();
        assert!(matches!(
            s.add_trusted_key(&key("f1")),
            Err(StoreError::Conflict(_))
        ));
        assert_eq!(s.list_trusted_keys().unwrap().len(), 1);
        s.remove_trusted_key("f1").unwrap();
        assert!(!s.is_trusted("f1").unwrap());
        assert!(matches!(
            s.remove_trusted_key("f1"),
            Err(StoreError::NotFound(_))
        ));
    }
}
