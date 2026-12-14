//! Assembles and signs a pack from files already gathered (and secret-checked) by the caller.
use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;

use super::archive::write_archive;
use super::manifest::{PackFile, PackManifest, PackSkillEntry, kind_of, valid_name, valid_version};
use super::sign::{sha256_hex, sign_manifest, signer_string};
use super::{PackError, PackResult};

pub struct PackMeta<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub description: &'a str,
    /// RFC 3339.
    pub created_at: &'a str,
    pub default_enabled: bool,
}

/// Builds `pack.toml`, signs it and writes the archive. Every path must be an allowed pack path.
pub fn build_pack(
    meta: &PackMeta<'_>,
    files: &BTreeMap<String, Vec<u8>>,
    key: &SigningKey,
) -> PackResult<Vec<u8>> {
    if !valid_name(meta.name) || !valid_version(meta.version) {
        return Err(PackError::Invalid("invalid pack name or version".into()));
    }
    let mut entries = Vec::new();
    let mut skills = Vec::new();
    for (path, data) in files {
        let kind = kind_of(path)
            .ok_or_else(|| PackError::Invalid(format!("'{path}' is not an allowed pack path")))?;
        entries.push(PackFile {
            path: path.clone(),
            sha256: sha256_hex(data),
            size: data.len() as u64,
            kind: kind.into(),
        });
        if kind == "skill" {
            let name = path.split('/').nth(1).unwrap_or_default().to_string();
            skills.push(PackSkillEntry {
                name,
                path: path.clone(),
                default_enabled: meta.default_enabled,
            });
        }
    }
    let manifest = PackManifest {
        format: 1,
        name: meta.name.into(),
        version: meta.version.into(),
        description: meta.description.into(),
        created_at: meta.created_at.into(),
        signer: signer_string(&key.verifying_key()),
        files: entries,
        skills,
    };
    manifest.validate()?;
    let text = toml::to_string(&manifest)
        .map_err(|e| PackError::Internal(format!("cannot write pack.toml: {e}")))?;
    let sig = sign_manifest(key, text.as_bytes());
    write_archive(text.as_bytes(), sig.as_bytes(), files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::archive::{Limits, read_archive};
    use crate::pack::verify::verify_archive;

    #[test]
    fn built_packs_verify_and_list_their_skills() {
        let key = SigningKey::from_bytes(&[3u8; 32]);
        let files: BTreeMap<String, Vec<u8>> = [
            ("AGENTS.md".to_string(), b"rules".to_vec()),
            ("skills/x/SKILL.md".to_string(), b"s".to_vec()),
        ]
        .into();
        let meta = PackMeta {
            name: "demo",
            version: "1.0.0",
            description: "d",
            created_at: "2026-01-01T00:00:00Z",
            default_enabled: false,
        };
        let bytes = build_pack(&meta, &files, &key).unwrap();
        assert_eq!(bytes, build_pack(&meta, &files, &key).unwrap());
        let v = verify_archive(read_archive(&bytes, &Limits::default()).unwrap()).unwrap();
        assert_eq!(v.manifest.skills.len(), 1);
        assert!(!v.manifest.skills[0].default_enabled);
        assert_eq!(v.archive().files, files);
    }

    #[test]
    fn paths_outside_the_layout_are_refused() {
        let key = SigningKey::from_bytes(&[3u8; 32]);
        let files: BTreeMap<String, Vec<u8>> = [("src/main.rs".to_string(), vec![])].into();
        let meta = PackMeta {
            name: "demo",
            version: "1.0.0",
            description: "",
            created_at: "2026-01-01T00:00:00Z",
            default_enabled: false,
        };
        assert!(build_pack(&meta, &files, &key).is_err());
    }
}
