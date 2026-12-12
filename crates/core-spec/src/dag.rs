//! Dependency graph checks and wave layering for spec tasks.

use std::collections::HashSet;

use crate::{SpecError, SpecTask};

/// Layers the tasks: wave 0 has no dependencies, wave N depends only on earlier waves.
/// Keys inside a wave keep document order. Rejects duplicate keys, unknown dependencies and
/// cycles. The `done` flag is ignored, so the layout is stable while work progresses.
pub fn waves(tasks: &[SpecTask]) -> Result<Vec<Vec<String>>, SpecError> {
    let mut known = HashSet::new();
    for t in tasks {
        if !known.insert(t.key.as_str()) {
            return Err(SpecError::DuplicateTask(t.key.clone()));
        }
    }
    for t in tasks {
        for dep in &t.depends_on {
            if !known.contains(dep.as_str()) {
                return Err(SpecError::UnknownDependency {
                    task: t.key.clone(),
                    dep: dep.clone(),
                });
            }
        }
    }
    let mut placed: HashSet<&str> = HashSet::new();
    let mut remaining: Vec<&SpecTask> = tasks.iter().collect();
    let mut out = Vec::new();
    while !remaining.is_empty() {
        let (ready, blocked): (Vec<_>, Vec<_>) = remaining
            .into_iter()
            .partition(|t| t.depends_on.iter().all(|d| placed.contains(d.as_str())));
        if ready.is_empty() {
            return Err(SpecError::Cycle(
                blocked.iter().map(|t| t.key.clone()).collect(),
            ));
        }
        placed.extend(ready.iter().map(|t| t.key.as_str()));
        out.push(ready.iter().map(|t| t.key.clone()).collect());
        remaining = blocked;
    }
    Ok(out)
}

/// Tasks that are not finished and whose dependencies are all in `done`, in document order.
pub fn ready<'a>(tasks: &'a [SpecTask], done: &HashSet<String>) -> Vec<&'a SpecTask> {
    tasks
        .iter()
        .filter(|t| !done.contains(&t.key) && t.depends_on.iter().all(|d| done.contains(d)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(key: &str, deps: &[&str]) -> SpecTask {
        SpecTask {
            key: key.into(),
            title: key.into(),
            done: false,
            depends_on: deps.iter().map(|d| d.to_string()).collect(),
            section: String::new(),
        }
    }

    #[test]
    fn diamond_layers_into_three_waves() {
        let tasks = [
            t("a", &[]),
            t("b", &["a"]),
            t("c", &["a"]),
            t("d", &["b", "c"]),
        ];
        let w = waves(&tasks).unwrap();
        assert_eq!(w, vec![vec!["a"], vec!["b", "c"], vec!["d"]]);
    }

    #[test]
    fn cycle_is_reported_with_the_stuck_tasks() {
        let tasks = [t("a", &["b"]), t("b", &["a"]), t("c", &[])];
        match waves(&tasks).unwrap_err() {
            SpecError::Cycle(keys) => assert_eq!(keys, vec!["a", "b"]),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn unknown_and_duplicate_are_rejected() {
        assert!(matches!(
            waves(&[t("a", &["zz"])]).unwrap_err(),
            SpecError::UnknownDependency { .. }
        ));
        assert!(matches!(
            waves(&[t("a", &[]), t("a", &[])]).unwrap_err(),
            SpecError::DuplicateTask(_)
        ));
    }

    #[test]
    fn ready_waits_for_all_dependencies() {
        let tasks = [t("a", &[]), t("b", &["a"]), t("c", &["a", "b"])];
        let mut done = HashSet::new();
        assert_eq!(
            ready(&tasks, &done)
                .iter()
                .map(|t| &t.key[..])
                .collect::<Vec<_>>(),
            ["a"]
        );
        done.insert("a".to_string());
        assert_eq!(
            ready(&tasks, &done)
                .iter()
                .map(|t| &t.key[..])
                .collect::<Vec<_>>(),
            ["b"]
        );
    }
}
