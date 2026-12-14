//! `anvil pack`: keys, export, import, trust, skills, apply and adapter templates.
use std::path::{Path, PathBuf};

use anvil_protocol::{
    AddTrustRequest, ApplyPackRequest, ApplyPackResponse, EnableAdapterRequest,
    EnableAdapterResponse, ExportPackRequest, InspectResponse, InstallResponse, KeygenResponse,
    PackInfo, ToggleSkillRequest, TrustedKeyInfo,
};
use anyhow::{Context, bail};
use clap::{Args, Subcommand};

use crate::level1::send_json;

#[derive(Debug, Args)]
pub struct PackArgs {
    #[command(subcommand)]
    action: PackCmd,
}

#[derive(Debug, Subcommand)]
pub enum PackCmd {
    /// Create the signing key used by `export` (never overwrites an existing key)
    Keygen,
    /// Write a signed .anvilpack from a project (and your skills)
    Export {
        name: String,
        version: String,
        /// Comma-separated: agents, steering, specs, skills, knowledge, adapters
        #[arg(long, value_delimiter = ',', required = true)]
        include: Vec<String>,
        /// Project id (default: the project of the current folder)
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "")]
        description: String,
        /// Output file (default: <name>-<version>.anvilpack)
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Verify a pack file and show who signed it. Installs nothing, trusts nothing.
    Inspect { file: PathBuf },
    /// Install a pack from a trusted signer
    Import {
        file: PathBuf,
        /// Trust the signer with this fingerprint, together with this install
        #[arg(long)]
        trust: Option<String>,
    },
    /// List installed packs
    List,
    /// Remove an installed pack
    Remove {
        pack: String,
        #[arg(long)]
        version: Option<String>,
    },
    /// Manage trusted signing keys
    Trust {
        #[command(subcommand)]
        action: TrustCmd,
    },
    /// Turn pack skills on or off, or add one of your own
    Skill {
        #[command(subcommand)]
        action: SkillCmd,
    },
    /// Copy a pack's agents, steering, specs and skills into a project
    Apply {
        pack: String,
        #[arg(long)]
        project: String,
        /// Overwrite files that differ
        #[arg(long)]
        force: bool,
        #[arg(long)]
        version: Option<String>,
    },
    /// Adapter templates stored in packs
    Adapter {
        #[command(subcommand)]
        action: AdapterCmd,
    },
}

#[derive(Debug, Subcommand)]
pub enum TrustCmd {
    /// Trust a signer (`ed25519:<base64 key>`)
    Add {
        public_key: String,
        #[arg(long, default_value = "added by hand")]
        label: String,
    },
    List,
    Remove {
        fingerprint: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillCmd {
    /// Takes effect for new sessions and the next wave, never mid-wave
    On {
        pack: String,
        skill: String,
        #[arg(long)]
        version: Option<String>,
    },
    Off {
        pack: String,
        skill: String,
        #[arg(long)]
        version: Option<String>,
    },
    /// Validate a skill directory (with a SKILL.md) and copy it into <data-dir>/skills
    Add {
        dir: PathBuf,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum AdapterCmd {
    /// Show the command an adapter template would run; with --yes, enable it
    Enable {
        pack: String,
        id: String,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        version: Option<String>,
    },
}

pub fn format_packs(packs: &[PackInfo]) -> String {
    if packs.is_empty() {
        return "No packs installed.\n".into();
    }
    let mut out = String::new();
    for p in packs {
        out += &format!(
            "{} {}  signer {}\n",
            p.name,
            p.version,
            &p.signer_fingerprint[..p.signer_fingerprint.len().min(16)]
        );
        for s in &p.skills {
            out += &format!(
                "  skill {} [{}] {}\n",
                s.name,
                if s.enabled { "on" } else { "off" },
                s.description
            );
        }
        for a in &p.adapters {
            out += &format!("  adapter {a} (inactive until enabled)\n");
        }
    }
    out
}

pub fn format_inspect(i: &InspectResponse) -> String {
    format!(
        "{} {}\nsigner      {}\ntrusted     {}\nfiles       {}\nskills      {}\n",
        i.name,
        i.version,
        i.signer.fingerprint,
        if i.signer.trusted { "yes" } else { "no" },
        i.files.len(),
        if i.skills.is_empty() {
            "none".into()
        } else {
            i.skills.join(", ")
        }
    )
}

async fn resolve_version(
    client: &reqwest::Client,
    base: &str,
    pack: &str,
    given: Option<String>,
) -> anyhow::Result<String> {
    let packs: Vec<PackInfo> = send_json(client.get(format!("{base}/v1/packs"))).await?;
    let mut versions: Vec<String> = packs
        .into_iter()
        .filter(|p| p.name == pack)
        .map(|p| p.version)
        .collect();
    if let Some(v) = given {
        if versions.contains(&v) {
            return Ok(v);
        }
        bail!("pack {pack} {v} is not installed");
    }
    match versions.len() {
        0 => bail!("pack {pack} is not installed"),
        1 => Ok(versions.remove(0)),
        _ => bail!(
            "pack {pack} has several versions ({}); pass --version",
            versions.join(", ")
        ),
    }
}

/// Raw-body POST whose error body carries `{"error": ...}`.
async fn post_bytes(
    client: &reqwest::Client,
    url: String,
    body: Vec<u8>,
) -> anyhow::Result<reqwest::Response> {
    Ok(client.post(url).body(body).send().await?)
}

async fn error_of(res: reqwest::Response) -> anyhow::Error {
    let status = res.status();
    let body: serde_json::Value = res.json().await.unwrap_or_default();
    match body["error"].as_str() {
        Some(m) => anyhow::anyhow!("{m}"),
        None => anyhow::anyhow!("anvild returned {status}"),
    }
}

/// Copies `dir` (one skill) into `<data_dir>/skills/<name>/` after validating its SKILL.md.
pub fn skill_add(data_dir: &Path, dir: &Path, force: bool) -> anyhow::Result<String> {
    let dir = dir
        .canonicalize()
        .with_context(|| format!("{} not found", dir.display()))?;
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .context("the skill directory has no name")?;
    let text = std::fs::read_to_string(dir.join("SKILL.md"))
        .with_context(|| format!("{}/SKILL.md is missing or not UTF-8", dir.display()))?;
    anvil_spec::pack::parse_skill(&text, &name)?;
    let target = data_dir.join("skills").join(&name);
    if target.exists() {
        if !force {
            bail!("skill '{name}' already exists; pass --force to replace it");
        }
        std::fs::remove_dir_all(&target)?;
    }
    copy_files(&dir, &target)?;
    Ok(name)
}

fn copy_files(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let kind = e.file_type()?;
        let dest = to.join(e.file_name());
        if kind.is_dir() {
            copy_files(&e.path(), &dest)?;
        } else if kind.is_file() {
            std::fs::copy(e.path(), dest)?;
        }
    }
    Ok(())
}

pub async fn run(
    client: &reqwest::Client,
    base: &str,
    data_dir: &Path,
    args: PackArgs,
) -> anyhow::Result<()> {
    match args.action {
        PackCmd::Keygen => {
            let k: KeygenResponse =
                send_json(client.post(format!("{base}/v1/packs/keygen"))).await?;
            println!(
                "fingerprint {}\npublic key  {}",
                k.fingerprint, k.public_key
            );
        }
        PackCmd::Export {
            name,
            version,
            include,
            project,
            description,
            out,
        } => {
            let project_id = match project {
                Some(p) => Some(p),
                None if include.iter().all(|i| i == "skills") => None,
                None => Some(crate::knowledge::resolve_project(client, base, None).await?),
            };
            let res = client
                .post(format!("{base}/v1/packs/export"))
                .json(&ExportPackRequest {
                    name: name.clone(),
                    version: version.clone(),
                    description,
                    include,
                    project_id,
                })
                .send()
                .await?;
            if !res.status().is_success() {
                return Err(error_of(res).await);
            }
            let out = out.unwrap_or_else(|| PathBuf::from(format!("{name}-{version}.anvilpack")));
            let bytes = res.bytes().await?;
            std::fs::write(&out, &bytes)?;
            println!("wrote {} ({} bytes)", out.display(), bytes.len());
        }
        PackCmd::Inspect { file } => {
            let res = post_bytes(
                client,
                format!("{base}/v1/packs/inspect"),
                std::fs::read(&file)?,
            )
            .await?;
            if !res.status().is_success() {
                return Err(error_of(res).await);
            }
            print!("{}", format_inspect(&res.json().await?));
        }
        PackCmd::Import { file, trust } => {
            let mut url = format!("{base}/v1/packs/import");
            if let Some(t) = &trust {
                url.push_str(&format!("?trust_fingerprint={t}"));
            }
            let res = post_bytes(client, url, std::fs::read(&file)?).await?;
            if res.status() == reqwest::StatusCode::FORBIDDEN {
                let msg = error_of(res).await;
                bail!(
                    "{msg}\nCheck this fingerprint with the pack's author, then run again with --trust <fingerprint>"
                );
            }
            if !res.status().is_success() {
                return Err(error_of(res).await);
            }
            let done: InstallResponse = res.json().await?;
            println!("installed {} {}", done.name, done.version);
            if done.newly_trusted {
                println!("trusted signer {}", done.signer_fingerprint);
            }
        }
        PackCmd::List => {
            let packs: Vec<PackInfo> = send_json(client.get(format!("{base}/v1/packs"))).await?;
            print!("{}", format_packs(&packs));
        }
        PackCmd::Remove { pack, version } => {
            let v = resolve_version(client, base, &pack, version).await?;
            let res = client
                .delete(format!("{base}/v1/packs/{pack}/{v}"))
                .send()
                .await?;
            if !res.status().is_success() {
                return Err(error_of(res).await);
            }
            println!("removed {pack} {v}");
        }
        PackCmd::Trust { action } => match action {
            TrustCmd::Add { public_key, label } => {
                let k: TrustedKeyInfo = send_json(
                    client
                        .post(format!("{base}/v1/packs/trust"))
                        .json(&AddTrustRequest { public_key, label }),
                )
                .await?;
                println!("trusted {}", k.fingerprint);
            }
            TrustCmd::List => {
                let keys: Vec<TrustedKeyInfo> =
                    send_json(client.get(format!("{base}/v1/packs/trust"))).await?;
                if keys.is_empty() {
                    println!("No trusted signers.");
                }
                for k in keys {
                    println!("{}  {}", k.fingerprint, k.label);
                }
            }
            TrustCmd::Remove { fingerprint } => {
                let res = client
                    .delete(format!("{base}/v1/packs/trust/{fingerprint}"))
                    .send()
                    .await?;
                if !res.status().is_success() {
                    return Err(error_of(res).await);
                }
                println!("removed {fingerprint}");
            }
        },
        PackCmd::Skill { action } => match action {
            SkillCmd::Add { dir, force } => {
                let name = skill_add(data_dir, &dir, force)?;
                println!(
                    "added skill {name} to {}",
                    data_dir.join("skills").display()
                );
            }
            SkillCmd::On {
                pack,
                skill,
                version,
            } => toggle(client, base, &pack, &skill, version, true).await?,
            SkillCmd::Off {
                pack,
                skill,
                version,
            } => toggle(client, base, &pack, &skill, version, false).await?,
        },
        PackCmd::Apply {
            pack,
            project,
            force,
            version,
        } => {
            let v = resolve_version(client, base, &pack, version).await?;
            let res = client
                .post(format!("{base}/v1/packs/{pack}/{v}/apply"))
                .json(&ApplyPackRequest {
                    project_id: project,
                    force,
                })
                .send()
                .await?;
            if res.status() == reqwest::StatusCode::CONFLICT {
                let body: serde_json::Value = res.json().await.unwrap_or_default();
                let list: Vec<String> = body["differing"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if !list.is_empty() {
                    bail!(
                        "these files differ and were not written (use --force to overwrite):\n  {}",
                        list.join("\n  ")
                    );
                }
                bail!("{}", body["error"].as_str().unwrap_or("conflict"));
            }
            if !res.status().is_success() {
                return Err(error_of(res).await);
            }
            let done: ApplyPackResponse = res.json().await?;
            for w in &done.written {
                println!("wrote {w}");
            }
            if done.written.is_empty() {
                println!("Nothing to write; the project already matches the pack.");
            }
        }
        PackCmd::Adapter {
            action:
                AdapterCmd::Enable {
                    pack,
                    id,
                    yes,
                    version,
                },
        } => {
            let v = resolve_version(client, base, &pack, version).await?;
            let r: EnableAdapterResponse = send_json(
                client
                    .post(format!("{base}/v1/packs/{pack}/{v}/adapters/{id}/enable"))
                    .json(&EnableAdapterRequest { confirm: yes }),
            )
            .await?;
            println!("adapter {} would run: {}", r.adapter_id, r.command);
            if yes {
                println!("{}", r.message);
            } else {
                println!("Not enabled. Run again with --yes to enable it.");
            }
        }
    }
    Ok(())
}

async fn toggle(
    client: &reqwest::Client,
    base: &str,
    pack: &str,
    skill: &str,
    version: Option<String>,
    enabled: bool,
) -> anyhow::Result<()> {
    let v = resolve_version(client, base, pack, version).await?;
    let res = client
        .put(format!("{base}/v1/packs/{pack}/{v}/skills/{skill}"))
        .json(&ToggleSkillRequest { enabled })
        .send()
        .await?;
    if !res.status().is_success() {
        return Err(error_of(res).await);
    }
    println!(
        "skill {skill} is {}; new sessions and the next wave pick it up",
        if enabled { "on" } else { "off" }
    );
    Ok(())
}

#[cfg(test)]
mod tests;
