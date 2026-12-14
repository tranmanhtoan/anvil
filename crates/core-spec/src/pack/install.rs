//! Import: the seven fail-closed steps of design section 7. Nothing touches the data dir or the
//! database before every check has passed.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anvil_protocol::AdapterManifest;
use anvil_store::{PackRow, Store, TrustedKey};
use chrono::Utc;

use super::archive::{Limits, read_archive};
use super::knowledge::validate_index;
use super::sign::sha256_hex;
use super::verify::{VerifiedPack, verify_archive};
use super::{PackError, PackResult, parse_skill};

pub const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// A failure injected at one point, for tests of the rollback paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    AfterExtract,
    BeforeCommit,
}

#[derive(Debug, Default, Clone)]
pub struct InstallOptions {
    /// `--trust <fingerprint>`: held until the install commits.
    pub trust_fingerprint: Option<String>,
    pub fault: Option<Fault>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub version: String,
    pub fingerprint: String,
    pub newly_trusted: bool,
}

/// What `inspect` reports. No trust change, nothing written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspected {
    pub name: String,
    pub version: String,
    pub description: String,
    pub fingerprint: String,
    pub trusted: bool,
    pub files: Vec<String>,
    pub skills: Vec<String>,
}

pub fn packs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("packs")
}

pub fn pack_dir(data_dir: &Path, name: &str, version: &str) -> PathBuf {
    packs_dir(data_dir).join(name).join(version)
}

fn invalid(msg: impl Into<String>) -> PackError {
    PackError::Invalid(msg.into())
}

/// Steps 1 to 4.
fn open(body: &[u8]) -> PackResult<VerifiedPack> {
    if body.len() > MAX_BODY_BYTES {
        return Err(PackError::TooLarge);
    }
    verify_archive(read_archive(body, &Limits::default())?)
}

/// Step 6: the files under `files/` equal the manifest list, sizes and SHA-256 included.
fn check_files(v: &VerifiedPack) -> PackResult<()> {
    let listed: BTreeSet<&str> = v.manifest.files.iter().map(|f| f.path.as_str()).collect();
    for have in v.archive.files.keys() {
        if !listed.contains(have.as_str()) {
            return Err(invalid(format!("file '{have}' is not listed in pack.toml")));
        }
    }
    for f in &v.manifest.files {
        let data = v
            .archive
            .files
            .get(&f.path)
            .ok_or_else(|| invalid(format!("listed file '{}' is missing", f.path)))?;
        if data.len() as u64 != f.size || sha256_hex(data) != f.sha256 {
            return Err(invalid(format!(
                "file '{}' does not match its hash",
                f.path
            )));
        }
    }
    Ok(())
}

fn text<'a>(path: &str, data: &'a [u8]) -> PackResult<&'a str> {
    std::str::from_utf8(data).map_err(|_| invalid(format!("'{path}' is not UTF-8")))
}

fn has_env_key(v: &toml::Value) -> bool {
    match v {
        toml::Value::Table(t) => t.contains_key("env") || t.values().any(has_env_key),
        toml::Value::Array(a) => a.iter().any(has_env_key),
        _ => false,
    }
}

/// Step 7, validation half: each file is read with the parser that will read it later.
fn check_contents(v: &VerifiedPack) -> PackResult<()> {
    for f in &v.manifest.files {
        let data = &v.archive.files[&f.path];
        match f.kind.as_str() {
            "spec" if f.path.ends_with("/tasks.md") => {
                crate::parse_tasks(text(&f.path, data)?)
                    .map_err(|e| invalid(format!("'{}': {e}", f.path)))?;
            }
            "adapter" => {
                let raw = text(&f.path, data)?;
                AdapterManifest::from_toml_str(raw)
                    .map_err(|e| invalid(format!("'{}': {e}", f.path)))?;
                let value: toml::Value = toml::from_str(raw).map_err(|e| invalid(e.to_string()))?;
                if has_env_key(&value) {
                    return Err(invalid(format!("'{}' sets env values", f.path)));
                }
            }
            "knowledge" => {
                validate_index(data)?;
            }
            _ => {}
        }
    }
    for s in &v.manifest.skills {
        let data = &v.archive.files[&s.path];
        parse_skill(text(&s.path, data)?, &s.name)?;
    }
    Ok(())
}

fn summary(v: &VerifiedPack, trusted: bool) -> Inspected {
    Inspected {
        name: v.manifest.name.clone(),
        version: v.manifest.version.clone(),
        description: v.manifest.description.clone(),
        fingerprint: v.fingerprint.clone(),
        trusted,
        files: v.manifest.files.iter().map(|f| f.path.clone()).collect(),
        skills: v.manifest.skills.iter().map(|s| s.name.clone()).collect(),
    }
}

/// Verifies a pack and reports its signer. Writes nothing and changes no trust.
pub fn inspect_pack(store: &Store, body: &[u8]) -> PackResult<Inspected> {
    let v = open(body)?;
    check_files(&v)?;
    check_contents(&v)?;
    Ok(summary(&v, store.is_trusted(&v.fingerprint)?))
}

/// Removes the staging directory, a half-installed target and any empty directory this import
/// created, unless disarmed.
struct Staging {
    /// `packs/` when this import created it, else `None`.
    created_root: Option<PathBuf>,
    dir: PathBuf,
    target: PathBuf,
    renamed: bool,
    armed: bool,
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
        if self.renamed {
            let _ = std::fs::remove_dir_all(&self.target);
        }
        if let Some(parent) = self.target.parent() {
            let _ = std::fs::remove_dir(parent);
        }
        if let Some(root) = &self.created_root {
            let _ = std::fs::remove_dir(root);
        }
    }
}

fn extract(v: &VerifiedPack, dir: &Path) -> PackResult<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("pack.toml"), &v.manifest_bytes)?;
    if let Some(sig) = &v.archive.signature {
        std::fs::write(dir.join("pack.sig"), sig)?;
    }
    for (path, data) in &v.archive.files {
        let dest = dir.join("files").join(path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dest, data)?;
    }
    Ok(())
}

/// The full import. The signer is added to `trusted_keys` only in the transaction that records
/// the pack, so a pack that fails any step leaves the trust list untouched.
pub fn install_pack(
    store: &Store,
    data_dir: &Path,
    body: &[u8],
    opts: &InstallOptions,
) -> PackResult<Installed> {
    let v = open(body)?;
    let trusted = store.is_trusted(&v.fingerprint)?;
    let pending_trust = if trusted {
        None
    } else if opts.trust_fingerprint.as_deref() == Some(v.fingerprint.as_str()) {
        Some(TrustedKey {
            fingerprint: v.fingerprint.clone(),
            public_key_b64: v.public_key.clone(),
            label: format!("imported with {}", v.manifest.name),
            added_at: Utc::now().timestamp(),
        })
    } else {
        return Err(PackError::Untrusted(v.fingerprint.clone()));
    };
    check_files(&v)?;
    check_contents(&v)?;
    let (name, version) = (v.manifest.name.clone(), v.manifest.version.clone());
    if store.get_pack(&name, &version).is_ok() {
        return Err(PackError::Conflict(format!(
            "pack {name} {version} is already installed"
        )));
    }

    let root = packs_dir(data_dir);
    let root_existed = root.exists();
    let staging = root.join(format!(".staging-{}", uuid::Uuid::new_v4()));
    let final_dir = pack_dir(data_dir, &name, &version);
    let mut guard = Staging {
        created_root: (!root_existed).then_some(root),
        dir: staging.clone(),
        target: final_dir.clone(),
        renamed: false,
        armed: true,
    };
    extract(&v, &staging)?;
    if opts.fault == Some(Fault::AfterExtract) {
        return Err(PackError::Internal("injected failure after extract".into()));
    }

    let row = PackRow {
        name: name.clone(),
        version: version.clone(),
        signer_fingerprint: v.fingerprint.clone(),
        manifest_sha256: sha256_hex(&v.manifest_bytes),
        install_path: final_dir.to_string_lossy().into_owned(),
        installed_at: Utc::now().timestamp(),
    };
    let skills: Vec<(String, bool)> = v
        .manifest
        .skills
        .iter()
        .map(|s| (s.name.clone(), s.default_enabled))
        .collect();
    let fault = opts.fault;
    let target = final_dir.clone();
    let mut renamed = false;
    let res = store.install_pack_tx(pending_trust.as_ref(), &row, &skills, || {
        if fault == Some(Fault::BeforeCommit) {
            return Err("injected failure before commit".into());
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&staging, &target).map_err(|e| e.to_string())?;
        renamed = true;
        Ok(())
    });
    guard.renamed = renamed;
    res?;
    guard.armed = false;
    Ok(Installed {
        name,
        version,
        fingerprint: v.fingerprint,
        newly_trusted: pending_trust.is_some(),
    })
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
