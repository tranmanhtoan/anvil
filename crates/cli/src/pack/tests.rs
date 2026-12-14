use anvil_protocol::{PackSkillState, SignerStatus};
use clap::Parser;

use super::*;
use crate::{Cli, Commands};

fn parse(args: &[&str]) -> Result<PackArgs, clap::Error> {
    let mut argv = vec!["anvil", "pack"];
    argv.extend_from_slice(args);
    Cli::try_parse_from(argv).map(|cli| match cli.command {
        Commands::Pack(p) => p,
        other => panic!("not a pack command: {other:?}"),
    })
}

#[test]
fn subcommands_parse() {
    assert!(matches!(
        parse(&["keygen"]).unwrap().action,
        PackCmd::Keygen
    ));
    match parse(&[
        "export",
        "demo",
        "1.0.0",
        "--include",
        "agents,skills",
        "--out",
        "x.pack",
    ])
    .unwrap()
    .action
    {
        PackCmd::Export { include, out, .. } => {
            assert_eq!(include, ["agents", "skills"]);
            assert_eq!(out.unwrap().to_str(), Some("x.pack"));
        }
        other => panic!("{other:?}"),
    }
    assert!(parse(&["export", "demo", "1.0.0"]).is_err());
    assert!(matches!(
        parse(&["import", "a.anvilpack", "--trust", "ff"])
            .unwrap()
            .action,
        PackCmd::Import { trust: Some(_), .. }
    ));
    assert!(matches!(
        parse(&["skill", "on", "demo", "lint"]).unwrap().action,
        PackCmd::Skill {
            action: SkillCmd::On { .. }
        }
    ));
    assert!(matches!(
        parse(&["adapter", "enable", "demo", "x", "--yes"])
            .unwrap()
            .action,
        PackCmd::Adapter {
            action: AdapterCmd::Enable { yes: true, .. }
        }
    ));
    assert!(matches!(
        parse(&["apply", "demo", "--project", "p1", "--force"])
            .unwrap()
            .action,
        PackCmd::Apply { force: true, .. }
    ));
    assert!(matches!(
        parse(&["trust", "list"]).unwrap().action,
        PackCmd::Trust {
            action: TrustCmd::List
        }
    ));
}

#[test]
fn formatters_have_a_stable_shape() {
    let p = PackInfo {
        name: "demo".into(),
        version: "1.0.0".into(),
        description: String::new(),
        signer_fingerprint: "0123456789abcdef0123".into(),
        installed_at: 0,
        skills: vec![PackSkillState {
            name: "lint".into(),
            description: "Fixes".into(),
            enabled: true,
        }],
        adapters: vec!["tool-x".into()],
    };
    assert_eq!(
        format_packs(&[p]),
        "demo 1.0.0  signer 0123456789abcdef\n  skill lint [on] Fixes\n  adapter tool-x (inactive until enabled)\n"
    );
    assert_eq!(format_packs(&[]), "No packs installed.\n");
    let i = InspectResponse {
        name: "demo".into(),
        version: "1.0.0".into(),
        description: String::new(),
        signer: SignerStatus {
            fingerprint: "ab".into(),
            trusted: false,
        },
        files: vec!["AGENTS.md".into()],
        skills: vec![],
    };
    assert_eq!(
        format_inspect(&i),
        "demo 1.0.0\nsigner      ab\ntrusted     no\nfiles       1\nskills      none\n"
    );
}

fn skill_dir(root: &Path, name: &str, body: &str) -> PathBuf {
    let d = root.join(name);
    std::fs::create_dir_all(d.join("refs")).unwrap();
    std::fs::write(d.join("SKILL.md"), body).unwrap();
    std::fs::write(d.join("refs/notes.txt"), "n").unwrap();
    d
}

#[test]
fn skill_add_validates_copies_and_refuses_to_overwrite() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let good = skill_dir(
        tmp.path(),
        "lint",
        "---\nname: lint\ndescription: Fixes\n---\nBody\n",
    );
    assert_eq!(skill_add(&data, &good, false).unwrap(), "lint");
    assert!(data.join("skills/lint/SKILL.md").is_file());
    assert!(data.join("skills/lint/refs/notes.txt").is_file());
    let err = skill_add(&data, &good, false).unwrap_err().to_string();
    assert!(err.contains("--force"));
    std::fs::write(
        good.join("SKILL.md"),
        "---\nname: lint\ndescription: Newer\n---\nB\n",
    )
    .unwrap();
    skill_add(&data, &good, true).unwrap();
    assert!(
        std::fs::read_to_string(data.join("skills/lint/SKILL.md"))
            .unwrap()
            .contains("Newer")
    );
    let bad = skill_dir(
        tmp.path(),
        "other",
        "---\nname: wrong\ndescription: d\n---\n",
    );
    assert!(skill_add(&data, &bad, false).is_err());
    assert!(!data.join("skills/other").exists());
}

struct Node {
    state: anvil_daemon::AppState,
    client: reqwest::Client,
    base: String,
    data: PathBuf,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn node() -> Node {
    let data = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "t"],
        vec!["config", "user.email", "t@t"],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(&args)
                .current_dir(repo.path())
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(repo.path().join("AGENTS.md"), "# rules\n").unwrap();
    for args in [vec!["add", "."], vec!["commit", "-m", "i"]] {
        assert!(
            std::process::Command::new("git")
                .args(&args)
                .current_dir(repo.path())
                .status()
                .unwrap()
                .success()
        );
    }
    let adapters = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters");
    let state = anvil_daemon::AppState::new(data.path(), adapters).unwrap();
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        format!("Bearer {}", state.token).parse().unwrap(),
    );
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let app = anvil_daemon::build_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Node {
        state,
        client,
        base,
        data: data.path().to_path_buf(),
        _dirs: (data, repo),
    }
}

impl Node {
    fn project(&self) -> String {
        let root = self._dirs.1.path().to_string_lossy().into_owned();
        self.state
            .store
            .create_project("p", root, "main")
            .unwrap()
            .id
    }

    async fn pack(&self, action: PackCmd) -> anyhow::Result<()> {
        run(&self.client, &self.base, &self.data, PackArgs { action }).await
    }
}

#[tokio::test]
async fn export_then_import_across_two_data_dirs() {
    let (a, b) = (node().await, node().await);
    let out_dir = tempfile::tempdir().unwrap();
    let file = out_dir.path().join("demo.anvilpack");
    let pa = a.project();
    let pb = b.project();
    a.pack(PackCmd::Keygen).await.unwrap();
    let again = a.pack(PackCmd::Keygen).await.unwrap_err().to_string();
    assert!(again.contains("already exists"));
    let skills = tempfile::tempdir().unwrap();
    let skill = skill_dir(
        skills.path(),
        "lint",
        "---\nname: lint\ndescription: Fixes\n---\nBody\n",
    );
    a.pack(PackCmd::Skill {
        action: SkillCmd::Add {
            dir: skill,
            force: false,
        },
    })
    .await
    .unwrap();
    a.pack(PackCmd::Export {
        name: "demo".into(),
        version: "1.0.0".into(),
        include: vec!["agents".into(), "skills".into()],
        project: Some(pa),
        description: "d".into(),
        out: Some(file.clone()),
    })
    .await
    .unwrap();
    assert!(file.is_file());

    b.pack(PackCmd::Inspect { file: file.clone() })
        .await
        .unwrap();
    // Untrusted signer: the fingerprint is in the error and nothing is installed.
    let err = b
        .pack(PackCmd::Import {
            file: file.clone(),
            trust: None,
        })
        .await
        .unwrap_err()
        .to_string();
    let fp = a.state.store.list_trusted_keys().unwrap();
    assert!(fp.is_empty());
    assert!(
        err.contains("untrusted signer") && err.contains("--trust"),
        "{err}"
    );
    let fingerprint = err
        .split("untrusted signer ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert!(b.state.store.list_packs().unwrap().is_empty());

    b.pack(PackCmd::Import {
        file: file.clone(),
        trust: Some(fingerprint.clone()),
    })
    .await
    .unwrap();
    assert_eq!(b.state.store.list_packs().unwrap().len(), 1);
    assert!(b.state.store.is_trusted(&fingerprint).unwrap());
    b.pack(PackCmd::List).await.unwrap();

    b.pack(PackCmd::Skill {
        action: SkillCmd::On {
            pack: "demo".into(),
            skill: "lint".into(),
            version: None,
        },
    })
    .await
    .unwrap();
    assert_eq!(b.state.store.enabled_skill_toggles().unwrap().len(), 1);
    let missing = b
        .pack(PackCmd::Skill {
            action: SkillCmd::On {
                pack: "demo".into(),
                skill: "nope".into(),
                version: None,
            },
        })
        .await;
    assert!(missing.is_err());

    // Apply: the repo already has a different AGENTS.md? It has "# rules" — identical to the pack's.
    b.pack(PackCmd::Apply {
        pack: "demo".into(),
        project: pb.clone(),
        force: false,
        version: None,
    })
    .await
    .unwrap();
    assert!(
        b._dirs
            .1
            .path()
            .join(".kiro/skills/lint/SKILL.md")
            .is_file()
    );
    std::fs::write(b._dirs.1.path().join("AGENTS.md"), "mine\n").unwrap();
    let err = b
        .pack(PackCmd::Apply {
            pack: "demo".into(),
            project: pb.clone(),
            force: false,
            version: None,
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("AGENTS.md") && err.contains("--force"),
        "{err}"
    );
    b.pack(PackCmd::Apply {
        pack: "demo".into(),
        project: pb,
        force: true,
        version: None,
    })
    .await
    .unwrap();

    let unknown = b
        .pack(PackCmd::Adapter {
            action: AdapterCmd::Enable {
                pack: "demo".into(),
                id: "x".into(),
                yes: false,
                version: None,
            },
        })
        .await;
    assert!(unknown.is_err());
    b.pack(PackCmd::Trust {
        action: TrustCmd::List,
    })
    .await
    .unwrap();
    b.pack(PackCmd::Remove {
        pack: "demo".into(),
        version: None,
    })
    .await
    .unwrap();
    assert!(b.state.store.list_packs().unwrap().is_empty());
}
