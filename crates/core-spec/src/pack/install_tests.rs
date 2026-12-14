use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use ed25519_dalek::SigningKey;
use flate2::Compression;
use flate2::write::GzEncoder;

use super::*;
use crate::pack::archive::PackArchive;
use crate::pack::export::{PackMeta, build_pack};

const TASKS: &str = "# Tasks\n- [ ] `1.1` First task\n";

fn key() -> SigningKey {
    SigningKey::from_bytes(&[9u8; 32])
}

fn skill_md(name: &str) -> Vec<u8> {
    format!("---\nname: {name}\ndescription: Does {name}\n---\nBody\n").into_bytes()
}

fn files() -> BTreeMap<String, Vec<u8>> {
    [
        ("AGENTS.md", b"# Rules\n".to_vec()),
        (".kiro/steering/style.md", b"style\n".to_vec()),
        (".kiro/specs/feat/tasks.md", TASKS.as_bytes().to_vec()),
        ("skills/lint/SKILL.md", skill_md("lint")),
        ("skills/fmt/SKILL.md", skill_md("fmt")),
    ]
    .into_iter()
    .map(|(p, d)| (p.to_string(), d))
    .collect()
}

fn meta(version: &str) -> PackMeta<'_> {
    PackMeta {
        name: "demo",
        version,
        description: "demo pack",
        created_at: "2026-01-01T00:00:00Z",
        default_enabled: true,
    }
}

fn pack() -> Vec<u8> {
    build_pack(&meta("1.0.0"), &files(), &key()).unwrap()
}

fn fp() -> String {
    crate::pack::fingerprint(&key().verifying_key())
}

fn tree(dir: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, u64)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            if p.is_dir() {
                out.push((format!("{rel}/"), 0));
                walk(base, &p, out);
            } else {
                out.push((rel, std::fs::metadata(&p).unwrap().len()));
            }
        }
    }
    walk(dir, dir, &mut out);
    out
}

struct Env {
    dir: tempfile::TempDir,
    store: Store,
}

impl Env {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            store: Store::open_in_memory().unwrap(),
        }
    }

    fn install(&self, body: &[u8], trust: Option<&str>) -> PackResult<Installed> {
        install_pack(
            &self.store,
            self.dir.path(),
            body,
            &InstallOptions {
                trust_fingerprint: trust.map(String::from),
                fault: None,
            },
        )
    }

    fn snapshot(&self) -> (Vec<(String, u64)>, Vec<String>, Vec<String>) {
        (
            tree(self.dir.path()),
            self.store
                .list_packs()
                .unwrap()
                .into_iter()
                .map(|p| format!("{} {}", p.name, p.version))
                .collect(),
            self.store
                .list_trusted_keys()
                .unwrap()
                .into_iter()
                .map(|k| k.fingerprint)
                .collect(),
        )
    }

    fn assert_rejected_unchanged(&self, body: &[u8], trust: Option<&str>) -> PackError {
        let before = self.snapshot();
        let err = self.install(body, trust).unwrap_err();
        assert_eq!(self.snapshot(), before, "{err}");
        err
    }
}

/// A tar.gz built entry by entry, so tests can leave parts out or add extras.
fn raw(manifest: Option<&[u8]>, sig: Option<&[u8]>, files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut add = |path: &str, data: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_entry_type(tar::EntryType::Regular);
        b.append_data(&mut h, path, data).unwrap();
    };
    if let Some(m) = manifest {
        add("pack.toml", m);
    }
    if let Some(s) = sig {
        add("pack.sig", s);
    }
    for (p, d) in files {
        add(&format!("files/{p}"), d);
    }
    b.into_inner().unwrap().finish().unwrap()
}

fn parts(bytes: &[u8]) -> PackArchive {
    read_archive(bytes, &Limits::default()).unwrap()
}

#[test]
fn export_then_import_reproduces_files_byte_for_byte() {
    let env = Env::new();
    let done = env.install(&pack(), Some(&fp())).unwrap();
    assert!(done.newly_trusted);
    let base = pack_dir(env.dir.path(), "demo", "1.0.0");
    for (path, data) in files() {
        assert_eq!(
            std::fs::read(base.join("files").join(&path)).unwrap(),
            data,
            "{path}"
        );
    }
    assert!(base.join("pack.toml").exists() && base.join("pack.sig").exists());
    assert_eq!(
        env.store.list_skill_toggles("demo", "1.0.0").unwrap().len(),
        2
    );
    assert!(env.store.is_trusted(&fp()).unwrap());
    assert!(
        !tree(env.dir.path())
            .iter()
            .any(|(p, _)| p.contains(".staging"))
    );
}

#[test]
fn trusted_signers_need_no_flag_and_trust_is_inserted_once() {
    let env = Env::new();
    env.install(&pack(), Some(&fp())).unwrap();
    let second = build_pack(&meta("1.1.0"), &files(), &key()).unwrap();
    let done = env.install(&second, Some(&fp())).unwrap();
    assert!(!done.newly_trusted);
    assert_eq!(env.store.list_trusted_keys().unwrap().len(), 1);
}

#[test]
fn untrusted_signers_are_refused_without_a_trace() {
    let env = Env::new();
    let err = env.assert_rejected_unchanged(&pack(), None);
    assert_eq!(err, PackError::Untrusted(fp()));
    let err = env.assert_rejected_unchanged(&pack(), Some("0".repeat(64).as_str()));
    assert!(matches!(err, PackError::Untrusted(_)));
}

#[test]
fn each_tamper_case_is_rejected_and_leaves_no_residue() {
    let env = Env::new();
    env.store
        .add_trusted_key(&TrustedKey {
            fingerprint: fp(),
            public_key_b64: "k".into(),
            label: "t".into(),
            added_at: 1,
        })
        .unwrap();
    let good = parts(&pack());
    let (m, s) = (
        good.manifest.clone().unwrap(),
        good.signature.clone().unwrap(),
    );

    let mut flipped = good.files.clone();
    flipped.get_mut("AGENTS.md").unwrap()[0] ^= 1;
    let mut extra = good.files.clone();
    extra.insert("AGENTS.md.bak".into(), b"x".to_vec());
    let mut extra_ok_path = good.files.clone();
    extra_ok_path.insert(".kiro/steering/extra.md".into(), b"x".to_vec());
    let mut removed = good.files.clone();
    removed.remove("AGENTS.md");
    let mut bad_manifest = m.clone();
    bad_manifest[20] ^= 1;

    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("flipped file byte", raw(Some(&m), Some(&s), &flipped)),
        ("missing signature", raw(Some(&m), None, &good.files)),
        ("unlisted file", raw(Some(&m), Some(&s), &extra_ok_path)),
        ("removed file", raw(Some(&m), Some(&s), &removed)),
        (
            "tampered manifest",
            raw(Some(&bad_manifest), Some(&s), &good.files),
        ),
        ("no manifest", raw(None, Some(&s), &good.files)),
    ];
    for (what, body) in cases {
        let err = env.assert_rejected_unchanged(&body, Some(&fp()));
        assert!(!matches!(err, PackError::Internal(_)), "{what}: {err}");
    }
    assert_eq!(
        env.assert_rejected_unchanged(&raw(Some(&m), None, &good.files), None),
        PackError::Unsigned
    );
    // An entry outside the allowed prefixes is an archive-level failure.
    let _ = extra;
    let mut h = tar::Header::new_gnu();
    let name = b"files/../escape";
    h.as_old_mut().name[..name.len()].copy_from_slice(name);
    h.set_size(1);
    h.set_mode(0o644);
    h.set_entry_type(tar::EntryType::Regular);
    h.set_cksum();
    let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    b.append(&h, &b"x"[..]).unwrap();
    let traversal = b.into_inner().unwrap().finish().unwrap();
    let err = env.assert_rejected_unchanged(&traversal, Some(&fp()));
    assert!(err.to_string().contains("unsafe path"));
}

#[test]
fn a_tampered_file_with_trust_leaves_trusted_keys_empty() {
    let env = Env::new();
    let good = parts(&pack());
    let mut files = good.files.clone();
    files.get_mut("AGENTS.md").unwrap()[0] ^= 1;
    let body = raw(good.manifest.as_deref(), good.signature.as_deref(), &files);
    let err = env.assert_rejected_unchanged(&body, Some(&fp()));
    assert!(err.to_string().contains("hash"));
    assert!(env.store.list_trusted_keys().unwrap().is_empty());
    assert!(tree(env.dir.path()).is_empty());
}

#[test]
fn the_same_name_and_version_conflicts() {
    let env = Env::new();
    env.install(&pack(), Some(&fp())).unwrap();
    let before = env.snapshot();
    assert!(matches!(
        env.install(&pack(), None),
        Err(PackError::Conflict(_))
    ));
    assert_eq!(env.snapshot(), before);
}

#[test]
fn injected_failures_remove_staging_and_leave_no_rows() {
    for fault in [Fault::AfterExtract, Fault::BeforeCommit] {
        let env = Env::new();
        let before = env.snapshot();
        let res = install_pack(
            &env.store,
            env.dir.path(),
            &pack(),
            &InstallOptions {
                trust_fingerprint: Some(fp()),
                fault: Some(fault),
            },
        );
        assert!(res.is_err(), "{fault:?}");
        assert_eq!(env.snapshot(), before, "{fault:?}");
        assert!(env.store.list_trusted_keys().unwrap().is_empty());
    }
}

#[test]
fn a_rename_failure_rolls_back_the_transaction() {
    let env = Env::new();
    // A file where the pack's parent directory must go makes create_dir_all fail.
    std::fs::create_dir_all(env.dir.path().join("packs")).unwrap();
    std::fs::write(env.dir.path().join("packs/demo"), b"in the way").unwrap();
    let before = env.snapshot();
    assert!(env.install(&pack(), Some(&fp())).is_err());
    assert_eq!(env.snapshot(), before);
    assert!(env.store.list_trusted_keys().unwrap().is_empty());
}

fn pack_with(files: BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    build_pack(&meta("2.0.0"), &files, &key()).unwrap()
}

#[test]
fn content_that_its_parser_rejects_fails_the_whole_pack() {
    let env = Env::new();
    let mut bad_tasks = files();
    bad_tasks.insert(
        ".kiro/specs/feat/tasks.md".into(),
        b"- [ ] no id here\n".to_vec(),
    );
    let mut bad_adapter = files();
    bad_adapter.insert("adapters/x.adapter.toml".into(), b"id = 1".to_vec());
    let mut env_adapter = files();
    env_adapter.insert(
        "adapters/y.adapter.toml".into(),
        include_bytes!("../../../../adapters/mock.adapter.toml")
            .iter()
            .copied()
            .chain(*b"\n[env]\nTOKEN = \"abc\"\n")
            .collect(),
    );
    let mut bad_skill = files();
    bad_skill.insert("skills/lint/SKILL.md".into(), skill_md("other"));
    for (what, f) in [
        ("tasks", bad_tasks),
        ("adapter", bad_adapter),
        ("env", env_adapter),
        ("skill", bad_skill),
    ] {
        let err = env.assert_rejected_unchanged(&pack_with(f), Some(&fp()));
        assert!(matches!(err, PackError::Invalid(_)), "{what}: {err}");
    }
    let mut ok = files();
    ok.insert(
        "adapters/m.adapter.toml".into(),
        include_bytes!("../../../../adapters/mock.adapter.toml").to_vec(),
    );
    env.install(&pack_with(ok), Some(&fp())).unwrap();
}

fn index_line(provenance: &str, path: &str, text: &str) -> String {
    serde_json::json!({"path": path, "start_line": 1, "end_line": 2, "provenance": provenance, "text": text}).to_string()
}

#[test]
fn a_bad_knowledge_index_rejects_the_pack() {
    let env = Env::new();
    let secret = format!("AKIA{}", "ABCDEFGHIJKLMNOP");
    let many = format!("{}\n", index_line("human", "a.rs", "x")).repeat(20_001);
    let bodies = [
        index_line("ai", "a.rs", "x"),
        index_line("human", "a.rs", &secret),
        index_line("human", "/abs/a.rs", "x"),
        index_line("human", "a.rs", &"y".repeat(16 * 1024)),
        many,
    ];
    for body in bodies {
        let mut f = files();
        f.insert("knowledge/index.jsonl".into(), body.into_bytes());
        let err = env.assert_rejected_unchanged(&pack_with(f), Some(&fp()));
        assert!(err.to_string().contains("index.jsonl"), "{err}");
    }
    let mut f = files();
    f.insert(
        "knowledge/index.jsonl".into(),
        index_line("human", "a.rs", "fine").into_bytes(),
    );
    env.install(&pack_with(f), Some(&fp())).unwrap();
}

#[test]
fn inspect_reports_the_signer_and_changes_nothing() {
    let env = Env::new();
    let before = env.snapshot();
    let info = inspect_pack(&env.store, &pack()).unwrap();
    assert_eq!(info.fingerprint, fp());
    assert!(!info.trusted);
    assert_eq!(info.skills, ["fmt", "lint"]);
    assert_eq!(env.snapshot(), before);
    let mut w = Vec::new();
    w.write_all(b"junk").unwrap();
    assert!(inspect_pack(&env.store, &w).is_err());
}

#[test]
fn bodies_over_the_cap_are_too_large() {
    let env = Env::new();
    let big = vec![0u8; MAX_BODY_BYTES + 1];
    assert_eq!(env.install(&big, None).unwrap_err(), PackError::TooLarge);
}
