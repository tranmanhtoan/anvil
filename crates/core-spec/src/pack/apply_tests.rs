use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;

use super::*;
use crate::pack::archive::{Limits, read_archive};
use crate::pack::export::{PackMeta, build_pack};
use crate::pack::verify::verify_archive;

fn files() -> BTreeMap<String, Vec<u8>> {
    [
        ("AGENTS.md", "# rules\n"),
        (".kiro/steering/style.md", "style\n"),
        (".kiro/specs/feat/tasks.md", "# T\n- [ ] `1.1` One\n"),
        (
            "skills/lint/SKILL.md",
            "---\nname: lint\ndescription: d\n---\nb\n",
        ),
        ("knowledge/index.jsonl", ""),
        ("adapters/x.adapter.toml", "id = \"x\"\n"),
    ]
    .into_iter()
    .map(|(p, d)| (p.to_string(), d.as_bytes().to_vec()))
    .collect()
}

struct Rig {
    _tmp: tempfile::TempDir,
    files_dir: PathBuf,
    root: PathBuf,
    backup: PathBuf,
    manifest: PackManifest,
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let key = SigningKey::from_bytes(&[5u8; 32]);
    let meta = PackMeta {
        name: "demo",
        version: "1.0.0",
        description: "",
        created_at: "2026-01-01T00:00:00Z",
        default_enabled: false,
    };
    let bytes = build_pack(&meta, &files(), &key).unwrap();
    let v = verify_archive(read_archive(&bytes, &Limits::default()).unwrap()).unwrap();
    let files_dir = tmp.path().join("pack/files");
    for (p, d) in &v.archive().files {
        let dest = files_dir.join(p);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(dest, d).unwrap();
    }
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(root.join(".git/index"), b"index-bytes").unwrap();
    Rig {
        files_dir,
        backup: tmp.path().join("packs/.apply-1"),
        manifest: v.manifest.clone(),
        root,
        _tmp: tmp,
    }
}

fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut es: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            if p.is_dir() {
                out.push((format!("{rel}/"), vec![]));
                walk(base, &p, out);
            } else {
                out.push((rel, std::fs::read(&p).unwrap()));
            }
        }
    }
    walk(dir, dir, &mut out);
    out
}

fn run(r: &Rig, opts: ApplyOptions) -> PackResult<Vec<String>> {
    apply_pack(&r.files_dir, &r.manifest, &r.root, &r.backup, opts)
}

#[test]
fn files_land_where_the_table_says_and_knowledge_and_adapters_never() {
    let r = rig();
    let git_before = (
        std::fs::read(r.root.join(".git/HEAD")).unwrap(),
        std::fs::read(r.root.join(".git/index")).unwrap(),
    );
    let mut written = run(&r, ApplyOptions::default()).unwrap();
    written.sort();
    assert_eq!(
        written,
        [
            ".kiro/skills/lint/SKILL.md",
            ".kiro/specs/feat/tasks.md",
            ".kiro/steering/style.md",
            "AGENTS.md"
        ]
    );
    assert_eq!(
        std::fs::read(r.root.join(".kiro/skills/lint/SKILL.md")).unwrap(),
        files()["skills/lint/SKILL.md"]
    );
    assert!(!r.root.join("knowledge").exists() && !r.root.join("adapters").exists());
    assert!(!r.root.join("skills").exists());
    assert_eq!(
        git_before.0,
        std::fs::read(r.root.join(".git/HEAD")).unwrap()
    );
    assert_eq!(
        git_before.1,
        std::fs::read(r.root.join(".git/index")).unwrap()
    );
    // The result is a layout core-spec reads.
    let report = crate::scan(&r.root);
    assert!(report.issues.is_empty(), "{:?}", report.issues);
    assert_eq!(report.specs[0].id, "feat");
    // Applying again changes nothing.
    assert!(run(&r, ApplyOptions::default()).unwrap().is_empty());
}

#[test]
fn a_differing_destination_without_force_writes_nothing() {
    let r = rig();
    std::fs::write(r.root.join("AGENTS.md"), "mine\n").unwrap();
    let before = tree(&r.root);
    match run(&r, ApplyOptions::default()) {
        Err(PackError::Differs(list)) => assert_eq!(list, ["AGENTS.md"]),
        other => panic!("{other:?}"),
    }
    assert_eq!(tree(&r.root), before);
    assert!(!r.backup.exists());
}

#[test]
fn force_overwrites_and_keeps_a_backup() {
    let r = rig();
    std::fs::write(r.root.join("AGENTS.md"), "mine\n").unwrap();
    let written = run(
        &r,
        ApplyOptions {
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(written.len(), 4);
    assert_eq!(
        std::fs::read(r.root.join("AGENTS.md")).unwrap(),
        files()["AGENTS.md"]
    );
    assert_eq!(
        std::fs::read(r.backup.join("AGENTS.md")).unwrap(),
        b"mine\n"
    );
}

#[test]
fn a_write_error_on_the_third_file_restores_everything() {
    let r = rig();
    std::fs::write(r.root.join("AGENTS.md"), "mine\n").unwrap();
    std::fs::create_dir_all(r.root.join(".kiro/steering")).unwrap();
    std::fs::write(r.root.join(".kiro/steering/style.md"), "old style\n").unwrap();
    let before = tree(&r.root);
    let res = run(
        &r,
        ApplyOptions {
            force: true,
            fail_after_renames: Some(2),
        },
    );
    assert!(matches!(res, Err(PackError::Internal(_))));
    assert_eq!(tree(&r.root), before);
    assert!(!r.backup.exists());
}

#[test]
fn a_destination_behind_a_symlink_is_refused() {
    let r = rig();
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), r.root.join(".kiro")).unwrap();
        let res = run(&r, ApplyOptions::default());
        assert!(matches!(res, Err(PackError::Invalid(_))), "{res:?}");
        assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());
    }
    #[cfg(not(unix))]
    let _ = r;
}
