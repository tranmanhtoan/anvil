//! `requirements.md` reader: pulls out `**REQ-x.y:**` EARS clauses.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarsClause {
    pub id: String,
    pub text: String,
    /// Starts with an EARS keyword (WHEN, WHILE, IF, WHERE, THE SYSTEM) and contains SHALL.
    pub well_formed: bool,
}

pub fn parse_requirements(md: &str) -> Vec<EarsClause> {
    md.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let line = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .unwrap_or(line);
            let rest = line.trim_start().strip_prefix("**")?;
            let (id, text) = rest.split_once("**")?;
            let id = id.trim().trim_end_matches(':');
            if !id.starts_with("REQ-") {
                return None;
            }
            let text = text.trim_start_matches(':').trim().to_string();
            let starts = ["WHEN ", "WHILE ", "IF ", "WHERE ", "THE SYSTEM "]
                .iter()
                .any(|k| text.starts_with(k));
            Some(EarsClause {
                id: id.to_string(),
                well_formed: starts && text.contains("SHALL"),
                text,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_clauses_and_flags_malformed_ones() {
        let md = "## 1\n- **REQ-1.1:** WHEN a user logs in, THE SYSTEM SHALL greet them.\n- **REQ-1.2:** greet people\n- **Note:** ignored\n";
        let c = parse_requirements(md);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].id, "REQ-1.1");
        assert!(c[0].well_formed);
        assert!(!c[1].well_formed);
    }
}
