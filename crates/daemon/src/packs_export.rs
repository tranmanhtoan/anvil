//! `POST /v1/packs/export`: gathers files read-only, refuses anything secret, signs the pack.
use std::collections::BTreeMap;
use std::path::Path;

use anvil_protocol::ExportPackRequest;
use anvil_protocol::secrets::{contains_secret, is_secret_filename};
use anvil_spec::pack::export::{PackMeta, build_pack};
use anvil_spec::pack::knowledge::IndexLine;
use anvil_spec::pack::manifest::{MAX_FILE_BYTES, MAX_FILES, kind_of};
use anvil_spec::pack::{PackError, parse_skill};
use axum::Json;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use chrono::{SecondsFormat, Utc};

use crate::packs::{blocking, load_key};
use crate::{ApiError, AppState};

const SECTIONS: [&str; 6] = [
    "agents",
    "steering",
    "specs",
    "skills",
    "knowledge",
    "adapters",
];

fn bad(msg: impl Into<String>) -> PackError {
    PackError::Invalid(msg.into())
}

struct Gather {
    files: BTreeMap<String, Vec<u8>>,
}

impl Gather {
    /// Adds one file after the secret rules: the name, the size and, for text, the content.
    fn add(&mut self, rel: String, data: Vec<u8>) -> Result<(), PackError> {
        if is_secret_filename(&rel) {
            return Err(bad(format!("refusing secret file '{rel}'")));
        }
        if data.len() as u64 > MAX_FILE_BYTES {
            return Err(bad(format!("file '{rel}' is over 8 MiB")));
        }
        if contains_secret(&String::from_utf8_lossy(&data)) {
            return Err(bad(format!(
                "refusing '{rel}': its content looks like a secret"
            )));
        }
        if self.files.len() >= MAX_FILES {
            return Err(bad("too many files"));
        }
        self.files.insert(rel, data);
        Ok(())
    }

    /// Reads `dir/<name>` for every regular file whose name `keep` accepts. Links are skipped.
    fn add_dir(
        &mut self,
        dir: &Path,
        rel: &str,
        keep: impl Fn(&str) -> bool,
    ) -> Result<(), PackError> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Ok(());
        };
        let mut names: Vec<_> = rd.flatten().collect();
        names.sort_by_key(|e| e.file_name());
        for e in names {
            let name = e.file_name().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(e.path())?;
            if !meta.is_file() || !keep(&name) {
                continue;
            }
            self.add(format!("{rel}/{name}"), std::fs::read(e.path())?)?;
        }
        Ok(())
    }
}

fn has_env(raw: &str) -> bool {
    fn walk(v: &toml::Value) -> bool {
        match v {
            toml::Value::Table(t) => t.contains_key("env") || t.values().any(walk),
            toml::Value::Array(a) => a.iter().any(walk),
            _ => false,
        }
    }
    toml::from_str::<toml::Value>(raw).is_ok_and(|v| walk(&v))
}

fn gather(
    state: &AppState,
    root: Option<&Path>,
    include: &[String],
    chunks: Option<Vec<anvil_store::HumanChunk>>,
) -> Result<BTreeMap<String, Vec<u8>>, PackError> {
    let mut g = Gather {
        files: BTreeMap::new(),
    };
    let want = |s: &str| include.iter().any(|i| i == s);
    if let Some(root) = root {
        if want("agents") && root.join("AGENTS.md").is_file() {
            g.add("AGENTS.md".into(), std::fs::read(root.join("AGENTS.md"))?)?;
        }
        if want("steering") {
            g.add_dir(&root.join(".kiro/steering"), ".kiro/steering", |n| {
                kind_of(&format!(".kiro/steering/{n}")).is_some()
            })?;
        }
        if want("specs")
            && let Ok(rd) = std::fs::read_dir(root.join(".kiro/specs"))
        {
            let mut dirs: Vec<_> = rd.flatten().collect();
            dirs.sort_by_key(|e| e.file_name());
            for d in dirs {
                let name = d.file_name().to_string_lossy().into_owned();
                if !d.path().is_dir() {
                    continue;
                }
                g.add_dir(&d.path(), &format!(".kiro/specs/{name}"), |n| {
                    kind_of(&format!(".kiro/specs/{name}/{n}")).is_some()
                })?;
            }
        }
        if want("adapters") {
            g.add_dir(&root.join("adapters"), "adapters", |n| {
                kind_of(&format!("adapters/{n}")).is_some()
            })?;
            for (path, data) in &g.files {
                if path.starts_with("adapters/") && has_env(&String::from_utf8_lossy(data)) {
                    return Err(bad(format!("refusing '{path}': it sets env values")));
                }
            }
        }
    }
    if want("skills")
        && let Ok(rd) = std::fs::read_dir(state.data_dir.join("skills"))
    {
        let mut dirs: Vec<_> = rd.flatten().collect();
        dirs.sort_by_key(|e| e.file_name());
        for d in dirs {
            let name = d.file_name().to_string_lossy().into_owned();
            let file = d.path().join("SKILL.md");
            if !file.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&file)
                .map_err(|_| bad(format!("skill '{name}' is not UTF-8")))?;
            parse_skill(&text, &name)?;
            g.add(format!("skills/{name}/SKILL.md"), text.into_bytes())?;
        }
    }
    if let Some(chunks) = chunks {
        let mut out = String::new();
        for (path, start, end, text) in chunks {
            if contains_secret(&text) {
                return Err(bad(format!(
                    "refusing chunk of '{path}': it looks like a secret"
                )));
            }
            let line = IndexLine {
                path,
                start_line: start,
                end_line: end,
                provenance: "human".into(),
                text,
            };
            out.push_str(
                &serde_json::to_string(&line).map_err(|e| PackError::Internal(e.to_string()))?,
            );
            out.push('\n');
        }
        g.add("knowledge/index.jsonl".into(), out.into_bytes())?;
    }
    Ok(g.files)
}

pub(crate) async fn export(
    State(state): State<AppState>,
    Json(req): Json<ExportPackRequest>,
) -> Result<Response, ApiError> {
    crate::packs::check_name_version(&req.name, &req.version)?;
    if req.include.is_empty() || req.include.iter().any(|i| !SECTIONS.contains(&i.as_str())) {
        return Err(ApiError::BadRequest(format!(
            "include must list one or more of: {}",
            SECTIONS.join(", ")
        )));
    }
    if req.description.chars().count() > 500 {
        return Err(ApiError::BadRequest(
            "description is over 500 characters".into(),
        ));
    }
    let key = load_key(&state.data_dir)?
        .ok_or_else(|| ApiError::BadRequest("no signing key; run anvil pack keygen".into()))?;
    let needs_project = req.include.iter().any(|i| i != "skills");
    let project = match (&req.project_id, needs_project) {
        (Some(id), _) => Some(state.store.get_project(id)?),
        (None, true) => {
            return Err(ApiError::BadRequest(
                "project_id is required for this selection".into(),
            ));
        }
        (None, false) => None,
    };
    let chunks = if req.include.iter().any(|i| i == "knowledge") {
        let id = project.as_ref().map(|p| p.id.clone()).unwrap_or_default();
        Some(
            state
                .store
                .human_chunks_of_latest_run(&id)?
                .ok_or_else(|| {
                    ApiError::BadRequest(
                        "knowledge was requested but the project has no finished index run".into(),
                    )
                })?,
        )
    } else {
        None
    };
    let root = project.map(|p| std::path::PathBuf::from(p.root_path));
    let st = state.clone();
    let include = req.include.clone();
    let bytes = blocking(move || {
        let files = gather(&st, root.as_deref(), &include, chunks)?;
        if files.is_empty() {
            return Err(bad("nothing to export for this selection"));
        }
        let created = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        build_pack(
            &PackMeta {
                name: &req.name,
                version: &req.version,
                description: &req.description,
                created_at: &created,
                default_enabled: false,
            },
            &files,
            &key,
        )
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}
