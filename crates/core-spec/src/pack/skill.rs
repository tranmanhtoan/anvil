//! `SKILL.md` parser: a `---` front-matter block with `name:` and `description:`, then Markdown.
use super::manifest::valid_name;
use super::{PackError, PackResult};

pub const MAX_BODY_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkill {
    pub name: String,
    pub description: String,
    pub body: String,
}

fn bad<T>(msg: impl Into<String>) -> PackResult<T> {
    Err(PackError::Invalid(msg.into()))
}

/// `dir_name` is the directory the file lives in; `name:` must equal it.
pub fn parse_skill(text: &str, dir_name: &str) -> PackResult<ParsedSkill> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return bad("SKILL.md must start with a '---' front-matter block");
    };
    let mut name = None;
    let mut description = None;
    let mut consumed = 0;
    let mut closed = false;
    for line in rest.split_inclusive('\n') {
        consumed += line.len();
        let l = line.trim_end_matches(['\n', '\r']);
        if l == "---" {
            closed = true;
            break;
        }
        let Some((k, v)) = l.split_once(':') else {
            return bad(format!("front matter line '{l}' is not 'key: value'"));
        };
        let v = v.trim().to_string();
        match k.trim() {
            "name" if name.is_none() => name = Some(v),
            "description" if description.is_none() => description = Some(v),
            other => return bad(format!("unexpected or repeated front matter key '{other}'")),
        }
    }
    if !closed {
        return bad("front matter is not closed with '---'");
    }
    let Some(name) = name else {
        return bad("front matter is missing 'name:'");
    };
    let Some(description) = description else {
        return bad("front matter is missing 'description:'");
    };
    if !valid_name(&name) {
        return bad(format!("invalid skill name '{name}'"));
    }
    if name != dir_name {
        return bad(format!(
            "skill name '{name}' differs from its directory '{dir_name}'"
        ));
    }
    if !(1..=200).contains(&description.chars().count()) {
        return bad("description must be 1-200 characters");
    }
    let body = &rest[consumed..];
    if body.len() > MAX_BODY_BYTES {
        return bad("skill body is over 32 KiB");
    }
    Ok(ParsedSkill {
        name,
        description,
        body: body.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "---\nname: lint-fix\ndescription: Fixes lint errors\n---\n# Steps\nDo it.\n";

    #[test]
    fn accepts_a_valid_file() {
        let s = parse_skill(OK, "lint-fix").unwrap();
        assert_eq!(s.name, "lint-fix");
        assert_eq!(s.description, "Fixes lint errors");
        assert!(s.body.starts_with("# Steps"));
    }

    #[test]
    fn rejects_each_malformed_shape() {
        let cases = [
            ("no front matter\n", "start"),
            ("---\ndescription: d\n---\nbody", "name"),
            ("---\nname: a\n---\nbody", "description"),
            ("---\nname: a\ndescription: d\n", "closed"),
            (
                "---\nname: a\ndescription: first\n  second\n---\n",
                "not 'key: value'",
            ),
            (
                "---\nname: a\ndescription: d\nextra: 1\n---\n",
                "unexpected",
            ),
            (
                "---\nname: A_b\ndescription: d\n---\n",
                "invalid skill name",
            ),
            ("---\nname: a\ndescription:\n---\n", "description must"),
        ];
        for (text, want) in cases {
            let err = parse_skill(text, "a").unwrap_err().to_string();
            assert!(err.contains(want), "{text:?} -> {err}");
        }
        let long = format!("---\nname: a\ndescription: {}\n---\n", "x".repeat(201));
        assert!(parse_skill(&long, "a").is_err());
    }

    #[test]
    fn name_must_match_the_directory() {
        let err = parse_skill(OK, "other").unwrap_err().to_string();
        assert!(err.contains("differs"));
    }

    #[test]
    fn body_over_32_kib_is_rejected() {
        let text = format!(
            "---\nname: a\ndescription: d\n---\n{}",
            "x".repeat(MAX_BODY_BYTES + 1)
        );
        assert!(parse_skill(&text, "a").is_err());
        let exact = format!(
            "---\nname: a\ndescription: d\n---\n{}",
            "x".repeat(MAX_BODY_BYTES)
        );
        assert!(parse_skill(&exact, "a").is_ok());
    }
}
