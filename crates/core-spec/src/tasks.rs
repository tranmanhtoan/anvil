//! `tasks.md` parser: checkbox lines with an id, plus `depends_on` annotations.
//!
//! Accepted task lines (list marker `-` or `*`):
//! - ``- [ ] `3.2` Title [depends_on: 2.1, 2.2]``
//! - `- [x] 1.1 Title depends_on: [1.0]`
//! - `- [ ] 2. Title` (Kiro numbering; the trailing dot is dropped)
//!
//! A `depends_on` annotation on a `#` heading applies to every task under it. A task never
//! depends on itself through a heading annotation.

use serde::{Deserialize, Serialize};

use crate::SpecError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecTask {
    pub key: String,
    pub title: String,
    /// The checkbox is ticked in `tasks.md`.
    pub done: bool,
    pub depends_on: Vec<String>,
    /// Heading the task sits under (empty before the first heading).
    pub section: String,
}

pub fn parse_tasks(md: &str) -> Result<Vec<SpecTask>, SpecError> {
    let mut tasks = Vec::new();
    let mut section = String::new();
    let mut section_deps: Vec<String> = Vec::new();
    for (idx, line) in md.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            let (title, deps) = extract_deps(trimmed.trim_start_matches('#'));
            section = title;
            section_deps = deps;
            continue;
        }
        let Some((done, rest)) = checkbox(trimmed) else {
            continue;
        };
        let (key, rest) = split_key(rest).ok_or_else(|| SpecError::Parse {
            line: idx + 1,
            message: "task checkbox has no id (use `1.2` or ``1.2``)".into(),
        })?;
        let rest = rest.trim_start_matches([':', '-', '\u{2014}', '\u{2013}', ' ', '\t']);
        let (title, own_deps) = extract_deps(rest);
        let mut depends_on = Vec::new();
        for dep in section_deps.iter().chain(own_deps.iter()) {
            if *dep != key && !depends_on.contains(dep) {
                depends_on.push(dep.clone());
            }
        }
        tasks.push(SpecTask {
            key,
            title,
            done,
            depends_on,
            section: section.clone(),
        });
    }
    Ok(tasks)
}

/// `- [x] rest` -> `(true, "rest")`.
fn checkbox(line: &str) -> Option<(bool, &str)> {
    let rest = line
        .strip_prefix("- [")
        .or_else(|| line.strip_prefix("* ["))?;
    let mut chars = rest.chars();
    let mark = chars.next()?;
    if chars.next()? != ']' {
        return None;
    }
    let done = match mark {
        ' ' => false,
        'x' | 'X' => true,
        _ => return None,
    };
    Some((done, chars.as_str().trim_start()))
}

fn split_key(rest: &str) -> Option<(String, &str)> {
    if let Some(inner) = rest.strip_prefix('`') {
        let end = inner.find('`')?;
        let key = inner[..end].trim();
        return (!key.is_empty()).then(|| (key.to_string(), &inner[end + 1..]));
    }
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let key = rest[..end].trim_end_matches('.');
    (!key.is_empty() && key.starts_with(|c: char| c.is_ascii_digit()))
        .then(|| (key.to_string(), &rest[end..]))
}

/// Splits `Title [depends_on: a, b]` into the title and the ids. Without an annotation the
/// whole trimmed text is the title.
pub(crate) fn extract_deps(text: &str) -> (String, Vec<String>) {
    const MARK: &str = "depends_on";
    let Some(idx) = text.find(MARK) else {
        return (text.trim().to_string(), Vec::new());
    };
    let title = text[..idx]
        .trim()
        .trim_end_matches(['[', '('])
        .trim_end()
        .to_string();
    let after = text[idx + MARK.len()..].trim_start_matches([':', ' ', '\t']);
    let list = match after.strip_prefix('[') {
        Some(inner) => inner.split(']').next().unwrap_or(inner),
        None => after.split([']', ')']).next().unwrap_or(after),
    };
    let deps = list
        .split(',')
        .map(|d| d.trim().trim_matches(['`', '\'', '"', ' ']).to_string())
        .filter(|d| !d.is_empty())
        .collect();
    (title, deps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keys_titles_checkboxes_and_both_dep_styles() {
        let md = "\
# Feature
## Wave 1
- [x] `1.1` Scaffold
- [ ] 1.2 Models depends_on: [1.1]
## Wave 2 [depends_on: 1.1, 1.2]
- [ ] `2.1`: Build it [depends_on: 1.1]
- [ ] 2. Kiro numbered
- not a task
";
        let t = parse_tasks(md).unwrap();
        assert_eq!(t.len(), 4);
        assert_eq!(
            (t[0].key.as_str(), t[0].title.as_str(), t[0].done),
            ("1.1", "Scaffold", true)
        );
        assert_eq!(t[1].depends_on, vec!["1.1"]);
        assert_eq!(t[1].title, "Models");
        assert_eq!(t[2].depends_on, vec!["1.1", "1.2"]);
        assert_eq!(t[2].title, "Build it");
        assert_eq!(t[2].section, "Wave 2");
        assert_eq!(t[3].key, "2");
    }

    #[test]
    fn heading_dependency_never_points_a_task_at_itself() {
        let md = "## W [depends_on: 1.1]\n- [ ] `1.1` a\n- [ ] `1.2` b\n";
        let t = parse_tasks(md).unwrap();
        assert!(t[0].depends_on.is_empty());
        assert_eq!(t[1].depends_on, vec!["1.1"]);
    }

    #[test]
    fn checkbox_without_id_is_an_error_with_line_number() {
        let err = parse_tasks("# T\n- [ ] Write docs\n").unwrap_err();
        assert!(matches!(err, SpecError::Parse { line: 2, .. }));
    }
}
