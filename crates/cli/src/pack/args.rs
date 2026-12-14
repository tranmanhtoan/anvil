//! Clap definitions for `anvil pack`.

use std::path::PathBuf;

use clap::{Args, Subcommand};

#[derive(Debug, Args)]
pub struct PackArgs {
    #[command(subcommand)]
    pub(crate) action: PackCmd,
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
