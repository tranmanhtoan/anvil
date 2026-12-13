//! Shared rules for files and text that must never enter an index, a pack or a log.

use std::sync::LazyLock;

use regex::Regex;

/// True when the file name (the last path segment) names a credential file:
/// `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`, `*.p12`, `*.keystore`, `.npmrc`, `.netrc`,
/// `credentials` and `credentials.*`. Matching is case-insensitive.
pub fn is_secret_filename(path: &str) -> bool {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("id_rsa")
        || name.ends_with(".p12")
        || name.ends_with(".keystore")
        || name == ".npmrc"
        || name == ".netrc"
        || name == "credentials"
        || name.starts_with("credentials.")
}

static CONTENT: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"AKIA[0-9A-Z]{16}",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"ghp_[A-Za-z0-9]{36}",
        r"\bsk-[A-Za-z0-9]{20,}",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("secret pattern"))
    .collect()
});

/// True when the text contains an AWS access key id, a PEM private key header, a GitHub personal
/// access token or an `sk-` API key. Content patterns are case-sensitive.
pub fn contains_secret(text: &str) -> bool {
    CONTENT.iter().any(|re| re.is_match(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_rules_have_a_positive_and_a_near_miss_each() {
        let secret = [
            ".env",
            ".env.local",
            "cfg/server.pem",
            "tls.key",
            "id_rsa",
            "id_rsa.pub",
            "store.p12",
            "release.keystore",
            ".npmrc",
            ".netrc",
            "credentials",
            "credentials.json",
            "a\\b\\.env",
        ];
        for f in secret {
            assert!(is_secret_filename(f), "{f}");
        }
        let fine = [
            "environment.rs",
            ".environment",
            "monkey.key.md",
            "keystore.rs",
            "pem.rs",
            "credentials_helper.rs",
            "npmrc",
            "",
        ];
        for f in fine {
            assert!(!is_secret_filename(f), "{f}");
        }
    }

    #[test]
    fn filename_matching_is_case_insensitive() {
        assert!(is_secret_filename(".ENV"));
        assert!(is_secret_filename("Server.PEM"));
        assert!(is_secret_filename("ID_RSA"));
    }

    #[test]
    fn content_rules_have_a_positive_and_a_near_miss_each() {
        let akia = format!("key = AKIA{}", "ABCDEFGHIJKLMNOP");
        assert!(contains_secret(&akia));
        assert!(!contains_secret("AKIA123"));
        assert!(contains_secret("-----BEGIN RSA PRIVATE KEY-----\nabc"));
        assert!(contains_secret("-----BEGIN PRIVATE KEY-----"));
        assert!(!contains_secret("-----BEGIN PUBLIC KEY-----"));
        assert!(contains_secret(&format!("token ghp_{}", "a".repeat(36))));
        assert!(!contains_secret(&format!("ghp_{}", "a".repeat(35))));
        assert!(contains_secret(&format!("sk-{}", "a1B2".repeat(5))));
        assert!(!contains_secret("sk-short"));
        assert!(!contains_secret(&format!(
            "task-{}",
            "abcdefghij".repeat(3)
        )));
    }

    #[test]
    fn content_matching_is_case_sensitive() {
        assert!(!contains_secret(&format!("akia{}", "ABCDEFGHIJKLMNOP")));
        assert!(!contains_secret("-----begin private key-----"));
    }
}
