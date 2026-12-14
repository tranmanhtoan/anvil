//! Reads Kiro-format `.kiro/specs/<feature>/` folders into a validated task DAG.

mod dag;
mod ears;
pub mod pack;
mod tasks;

use std::path::Path;

use serde::{Deserialize, Serialize};

pub use dag::{ready, waves};
pub use ears::{EarsClause, parse_requirements};
pub use tasks::{SpecTask, parse_tasks};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SpecError {
    #[error("tasks.md line {line}: {message}")]
    Parse { line: usize, message: String },
    #[error("duplicate task id '{0}'")]
    DuplicateTask(String),
    #[error("task '{task}' depends on unknown task '{dep}'")]
    UnknownDependency { task: String, dep: String },
    #[error("dependency cycle among tasks: {}", .0.join(", "))]
    Cycle(Vec<String>),
    #[error("{0}")]
    Io(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spec {
    /// Folder name under `.kiro/specs/`.
    pub id: String,
    /// Path relative to the project root, with `/` separators.
    pub spec_path: String,
    pub tasks: Vec<SpecTask>,
    /// Task keys grouped by wave (see [`waves`]).
    pub waves: Vec<Vec<String>>,
    pub requirements: Vec<EarsClause>,
    pub has_design: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecIssue {
    pub spec_id: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanReport {
    pub specs: Vec<Spec>,
    /// Folders that have a `tasks.md` but could not be loaded.
    pub issues: Vec<SpecIssue>,
}

/// Loads every `<project_root>/.kiro/specs/*/tasks.md`, sorted by folder name.
pub fn scan(project_root: &Path) -> ScanReport {
    let mut report = ScanReport::default();
    let Ok(entries) = std::fs::read_dir(project_root.join(".kiro").join("specs")) else {
        return report;
    };
    let mut dirs: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("tasks.md").is_file())
        .collect();
    dirs.sort();
    for dir in dirs {
        let id = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match load_spec(&dir, &id) {
            Ok(spec) => report.specs.push(spec),
            Err(e) => report.issues.push(SpecIssue {
                spec_id: id,
                message: e.to_string(),
            }),
        }
    }
    report
}

fn load_spec(dir: &Path, id: &str) -> Result<Spec, SpecError> {
    let read = |name: &str| std::fs::read_to_string(dir.join(name));
    let tasks_md = read("tasks.md").map_err(|e| SpecError::Io(format!("tasks.md: {e}")))?;
    let tasks = parse_tasks(&tasks_md)?;
    let waves = waves(&tasks)?;
    let requirements = read("requirements.md")
        .map(|md| parse_requirements(&md))
        .unwrap_or_default();
    Ok(Spec {
        id: id.to_string(),
        spec_path: format!(".kiro/specs/{id}"),
        tasks,
        waves,
        requirements,
        has_design: dir.join("design.md").is_file(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, feature: &str, file: &str, body: &str) {
        let dir = root.join(".kiro/specs").join(feature);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(file), body).unwrap();
    }

    #[test]
    fn scan_loads_good_specs_and_reports_bad_ones() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            "good",
            "tasks.md",
            "- [x] `1` a\n- [ ] `2` b depends_on: [1]\n",
        );
        write(
            root.path(),
            "good",
            "requirements.md",
            "- **REQ-1:** WHEN x, THE SYSTEM SHALL y.\n",
        );
        write(
            root.path(),
            "cyclic",
            "tasks.md",
            "- [ ] `1` a depends_on: [2]\n- [ ] `2` b depends_on: [1]\n",
        );
        let r = scan(root.path());
        assert_eq!(r.specs.len(), 1);
        assert_eq!(r.specs[0].spec_path, ".kiro/specs/good");
        assert_eq!(r.specs[0].waves, vec![vec!["1"], vec!["2"]]);
        assert_eq!(r.specs[0].requirements.len(), 1);
        assert_eq!(r.issues.len(), 1);
        assert_eq!(r.issues[0].spec_id, "cyclic");
    }

    #[test]
    fn scan_without_specs_dir_is_empty() {
        let root = tempfile::tempdir().unwrap();
        let r = scan(root.path());
        assert!(r.specs.is_empty() && r.issues.is_empty());
    }

    #[test]
    fn repo_phase1_spec_parses_into_a_valid_dag() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let r = scan(&root);
        let spec = r
            .specs
            .iter()
            .find(|s| s.id == "phase1-core")
            .expect("phase1-core spec");
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert!(spec.waves.len() >= 4);
    }
}
