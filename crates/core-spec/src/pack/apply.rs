//! `pack apply`: the only code that writes a pack's files into a user repository. It writes
//! plain files, never runs `git`, and is all-or-nothing.
use std::path::{Path, PathBuf};

use super::manifest::PackManifest;
use super::sign::sha256_hex;
use super::{PackError, PackResult};

#[derive(Debug, Default, Clone, Copy)]
pub struct ApplyOptions {
    pub force: bool,
    /// Fails the rename step after this many files went in place (rollback tests).
    pub fail_after_renames: Option<usize>,
}

/// Where a pack file lands, relative to the project root. `None`: never written.
pub fn destination(path: &str, kind: &str) -> Option<String> {
    match kind {
        "agents" | "steering" | "spec" => Some(path.to_string()),
        "skill" => Some(format!(".kiro/{path}")),
        _ => None,
    }
}

struct Item {
    dest: String,
    abs: PathBuf,
    data: Vec<u8>,
    existed: bool,
    tmp: PathBuf,
    backup: Option<PathBuf>,
    placed: bool,
}

fn inside(root: &Path, abs: &Path) -> PackResult<()> {
    let mut probe = abs.parent();
    while let Some(p) = probe {
        if p.exists() {
            let real = p.canonicalize()?;
            if real.starts_with(root) {
                return Ok(());
            }
            return Err(PackError::Invalid(format!(
                "'{}' resolves outside the project",
                abs.display()
            )));
        }
        probe = p.parent();
    }
    Err(PackError::Invalid("destination has no parent".into()))
}

/// Returns the project-relative paths written. Identical files are left alone and not listed.
pub fn apply_pack(
    files_dir: &Path,
    manifest: &PackManifest,
    root: &Path,
    backup_dir: &Path,
    opts: ApplyOptions,
) -> PackResult<Vec<String>> {
    let root = root.canonicalize()?;
    let mut items = Vec::new();
    let mut differing = Vec::new();
    for f in &manifest.files {
        let Some(dest) = destination(&f.path, &f.kind) else {
            continue;
        };
        let data = std::fs::read(files_dir.join(&f.path))?;
        if sha256_hex(&data) != f.sha256 {
            return Err(PackError::Internal(format!(
                "installed file '{}' no longer matches its hash",
                f.path
            )));
        }
        let abs = root.join(&dest);
        inside(&root, &abs)?;
        let existing = match std::fs::symlink_metadata(&abs) {
            Ok(m) if m.is_file() => Some(std::fs::read(&abs)?),
            Ok(_) => {
                return Err(PackError::Invalid(format!(
                    "'{dest}' exists and is not a regular file"
                )));
            }
            Err(_) => None,
        };
        if existing.as_deref() == Some(data.as_slice()) {
            continue;
        }
        if existing.is_some() {
            differing.push(dest.clone());
        }
        let name = abs.file_name().map(|n| n.to_string_lossy().into_owned());
        let tmp = abs.with_file_name(format!(
            ".{}.anvil-tmp-{}",
            name.unwrap_or_default(),
            uuid::Uuid::new_v4().simple()
        ));
        items.push(Item {
            dest,
            abs,
            data,
            existed: existing.is_some(),
            tmp,
            backup: None,
            placed: false,
        });
    }
    if !differing.is_empty() && !opts.force {
        return Err(PackError::Differs(differing));
    }
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let res = write_all(&mut items, backup_dir, opts, &mut created_dirs);
    if let Err(e) = res {
        rollback(&items, &created_dirs, backup_dir);
        return Err(e);
    }
    if !items.iter().any(|i| i.existed) {
        let _ = std::fs::remove_dir_all(backup_dir);
    }
    Ok(items.into_iter().map(|i| i.dest).collect())
}

fn write_all(
    items: &mut [Item],
    backup_dir: &Path,
    opts: ApplyOptions,
    created_dirs: &mut Vec<PathBuf>,
) -> PackResult<()> {
    for i in items.iter() {
        let parent = i.abs.parent().expect("destination parent");
        let mut missing = Vec::new();
        let mut p = parent;
        while !p.exists() {
            missing.push(p.to_path_buf());
            p = p.parent().expect("existing ancestor");
        }
        std::fs::create_dir_all(parent)?;
        created_dirs.extend(missing);
        std::fs::write(&i.tmp, &i.data)?;
    }
    for (n, i) in items.iter_mut().enumerate() {
        if opts.fail_after_renames == Some(n) {
            return Err(PackError::Internal("injected write failure".into()));
        }
        if i.existed {
            let b = backup_dir.join(&i.dest);
            std::fs::create_dir_all(b.parent().expect("backup parent"))?;
            std::fs::copy(&i.abs, &b)?;
            i.backup = Some(b);
        }
        std::fs::rename(&i.tmp, &i.abs)?;
        i.placed = true;
    }
    Ok(())
}

fn rollback(items: &[Item], created_dirs: &[PathBuf], backup_dir: &Path) {
    for i in items {
        let _ = std::fs::remove_file(&i.tmp);
        if !i.placed {
            continue;
        }
        match &i.backup {
            Some(b) => {
                let _ = std::fs::copy(b, &i.abs);
            }
            None => {
                let _ = std::fs::remove_file(&i.abs);
            }
        }
    }
    for d in created_dirs {
        let _ = std::fs::remove_dir(d);
    }
    let _ = std::fs::remove_dir_all(backup_dir);
}

#[cfg(test)]
#[path = "apply_tests.rs"]
mod tests;
