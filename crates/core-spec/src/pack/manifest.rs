//! `pack.toml`: parse and validate. Paths in the manifest are relative to the archive's `files/`.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::{PackError, PackResult};

pub const MAX_FILES: usize = 2_000;
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackFile {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackSkillEntry {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub default_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackManifest {
    pub format: u32,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub created_at: String,
    /// `ed25519:<base64 32-byte public key>`.
    pub signer: String,
    #[serde(default)]
    pub files: Vec<PackFile>,
    #[serde(default)]
    pub skills: Vec<PackSkillEntry>,
}

fn bad<T>(msg: impl Into<String>) -> PackResult<T> {
    Err(PackError::Invalid(msg.into()))
}

/// `^[a-z0-9][a-z0-9-]{0,63}$`
pub fn valid_name(s: &str) -> bool {
    let mut chars = s.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && s.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `^\d+\.\d+\.\d+$`
pub fn valid_version(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// A relative, forward-slash path with no `..`, no drive letter, no NUL and no empty segment.
pub fn check_rel_path(path: &str) -> PackResult<()> {
    if path.is_empty() || path.len() > 240 {
        return bad(format!("unsafe path '{path}': empty or too long"));
    }
    if path.contains('\0') || path.contains('\\') || path.starts_with('/') {
        return bad(format!("unsafe path '{path}'"));
    }
    let b = path.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return bad(format!("unsafe path '{path}': drive letter"));
    }
    if path
        .split('/')
        .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return bad(format!("unsafe path '{path}'"));
    }
    Ok(())
}

/// The kind a path must have, or `None` outside the allowed prefixes.
pub fn kind_of(path: &str) -> Option<&'static str> {
    let parts: Vec<&str> = path.split('/').collect();
    let md = |s: &str| s.ends_with(".md") && s.len() > 3;
    match parts.as_slice() {
        ["AGENTS.md"] => Some("agents"),
        [".kiro", "steering", f] if md(f) => Some("steering"),
        [".kiro", "specs", d, f]
            if !d.is_empty() && ["requirements.md", "design.md", "tasks.md"].contains(f) =>
        {
            Some("spec")
        }
        ["skills", d, "SKILL.md"] if valid_name(d) => Some("skill"),
        ["knowledge", "index.jsonl"] => Some("knowledge"),
        ["adapters", f] if f.ends_with(".adapter.toml") && f.len() > ".adapter.toml".len() => {
            Some("adapter")
        }
        _ => None,
    }
}

impl PackManifest {
    pub fn parse(bytes: &[u8]) -> PackResult<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| PackError::Invalid("pack.toml is not UTF-8".into()))?;
        let m: Self = toml::from_str(text)
            .map_err(|e| PackError::Invalid(format!("pack.toml: {}", e.message())))?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> PackResult<()> {
        if self.format != 1 {
            return bad(format!("unsupported pack format {}", self.format));
        }
        if !valid_name(&self.name) {
            return bad(format!("invalid pack name '{}'", self.name));
        }
        if !valid_version(&self.version) {
            return bad(format!("invalid pack version '{}'", self.version));
        }
        if self.description.chars().count() > 500 {
            return bad("description is over 500 characters");
        }
        if chrono::DateTime::parse_from_rfc3339(&self.created_at).is_err() {
            return bad("created_at is not an RFC 3339 timestamp");
        }
        if !self.signer.starts_with("ed25519:") {
            return bad("signer must be 'ed25519:<base64 public key>'");
        }
        if self.files.len() > MAX_FILES {
            return bad("too many files");
        }
        let mut seen = HashSet::new();
        let mut folded = HashSet::new();
        for f in &self.files {
            check_rel_path(&f.path)?;
            let Some(kind) = kind_of(&f.path) else {
                return bad(format!("path '{}' is outside the allowed prefixes", f.path));
            };
            if f.kind != kind {
                return bad(format!(
                    "file '{}' has kind '{}', expected '{kind}'",
                    f.path, f.kind
                ));
            }
            if f.sha256.len() != 64
                || !f
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return bad(format!("file '{}' has a malformed sha256", f.path));
            }
            if f.size > MAX_FILE_BYTES {
                return bad(format!("file '{}' is over 8 MiB", f.path));
            }
            if !seen.insert(f.path.as_str()) {
                return bad(format!("duplicate path '{}'", f.path));
            }
            if !folded.insert(f.path.to_lowercase()) {
                return bad(format!("case-folding duplicate path '{}'", f.path));
            }
        }
        let mut skill_names = HashSet::new();
        for s in &self.skills {
            if !valid_name(&s.name) || s.path != format!("skills/{}/SKILL.md", s.name) {
                return bad(format!("invalid skill entry '{}'", s.name));
            }
            if !skill_names.insert(s.name.as_str()) {
                return bad(format!("duplicate skill '{}'", s.name));
            }
            if !self.files.iter().any(|f| f.path == s.path) {
                return bad(format!("skill '{}' is not in the file list", s.name));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample(files: &str) -> String {
        format!(
            "format = 1\nname = \"demo\"\nversion = \"1.2.3\"\ndescription = \"d\"\n\
             created_at = \"2026-01-01T00:00:00Z\"\nsigner = \"ed25519:AAAA\"\n{files}"
        )
    }

    fn file(path: &str, kind: &str) -> String {
        format!(
            "[[files]]\npath = \"{path}\"\nsha256 = \"{}\"\nsize = 3\nkind = \"{kind}\"\n",
            "a".repeat(64)
        )
    }

    fn parse(s: &str) -> PackResult<PackManifest> {
        PackManifest::parse(s.as_bytes())
    }

    #[test]
    fn valid_manifest_parses() {
        let m = parse(&sample(&format!(
            "{}{}[[skills]]\nname = \"x\"\npath = \"skills/x/SKILL.md\"\ndefault_enabled = true\n",
            file("AGENTS.md", "agents"),
            file("skills/x/SKILL.md", "skill")
        )))
        .unwrap();
        assert_eq!(m.files.len(), 2);
        assert!(m.skills[0].default_enabled);
    }

    #[test]
    fn each_invalid_field_is_rejected() {
        let ok = sample("");
        assert!(parse(&ok).is_ok());
        for (from, to) in [
            ("format = 1", "format = 2"),
            ("name = \"demo\"", "name = \"Demo\""),
            ("name = \"demo\"", "name = \"-demo\""),
            ("version = \"1.2.3\"", "version = \"1.2\""),
            ("version = \"1.2.3\"", "version = \"1.2.x\""),
            ("2026-01-01T00:00:00Z", "yesterday"),
            ("ed25519:AAAA", "rsa:AAAA"),
        ] {
            assert!(parse(&ok.replace(from, to)).is_err(), "{to}");
        }
        let long = ok.replace(
            "description = \"d\"",
            &format!("description = \"{}\"", "x".repeat(501)),
        );
        assert!(parse(&long).is_err());
        let name65 = ok.replace("demo", &"a".repeat(65));
        assert!(parse(&name65).is_err());
        let bad_hash = sample(&file("AGENTS.md", "agents").replace(&"a".repeat(64), "XYZ"));
        assert!(parse(&bad_hash).is_err());
        let big = sample(&file("AGENTS.md", "agents").replace("size = 3", "size = 9000000"));
        assert!(parse(&big).is_err());
        assert!(parse(&sample(&file("AGENTS.md", "steering"))).is_err());
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        for p in [
            "../AGENTS.md",
            "skills/../AGENTS.md",
            "/AGENTS.md",
            "C:/x",
            "a\\b",
            "a\0b",
            "a//b",
            "./AGENTS.md",
            "",
        ] {
            assert!(check_rel_path(p).is_err(), "{p:?}");
        }
        assert!(check_rel_path(".kiro/steering/a.md").is_ok());
    }

    #[test]
    fn duplicates_and_case_folds_are_rejected() {
        let dup = sample(&format!(
            "{}{}",
            file("AGENTS.md", "agents"),
            file("AGENTS.md", "agents")
        ));
        assert!(parse(&dup).is_err());
        let fold = sample(&format!(
            "{}{}",
            file("skills/ab/SKILL.md", "skill"),
            file("skills/aB/SKILL.md", "skill")
        ));
        // `aB` is not a valid skill dir name, so it fails on the allowed prefixes; use steering.
        assert!(parse(&fold).is_err());
        let fold = sample(&format!(
            "{}{}",
            file(".kiro/steering/a.md", "steering"),
            file(".kiro/steering/A.md", "steering")
        ));
        let err = parse(&fold).unwrap_err().to_string();
        assert!(err.contains("case-folding"), "{err}");
    }

    #[test]
    fn paths_outside_the_allowed_prefixes_are_rejected() {
        for p in [
            "src/main.rs",
            ".git/config",
            "skills/x/other.md",
            "adapters/x.toml",
            ".kiro/specs/f/notes.md",
        ] {
            assert!(parse(&sample(&file(p, "agents"))).is_err(), "{p}");
        }
    }

    #[test]
    fn skill_entries_must_match_files() {
        let no_file = sample("[[skills]]\nname = \"x\"\npath = \"skills/x/SKILL.md\"\n");
        assert!(parse(&no_file).is_err());
        let wrong_path = sample(&format!(
            "{}[[skills]]\nname = \"y\"\npath = \"skills/x/SKILL.md\"\n",
            file("skills/x/SKILL.md", "skill")
        ));
        assert!(parse(&wrong_path).is_err());
    }
}
