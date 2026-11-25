//! Agent-facing tool names: `<server>__<tool>`, safe for every provider's name rules.

use sha2::{Digest, Sha256};

const MAX: usize = 64;

/// `server__tool`, or a sanitized, hash-suffixed form when that breaks `^[a-zA-Z0-9_-]{1,64}$`.
pub fn exposed(server: &str, tool: &str) -> String {
    let plain = format!("{server}__{tool}");
    if plain.len() <= MAX && plain.bytes().all(ok) {
        return plain;
    }
    let digest = Sha256::digest(plain.as_bytes());
    let suffix: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    let clean: String = plain
        .chars()
        .map(|c| if c.is_ascii() && ok(c as u8) { c } else { '_' })
        .take(MAX - suffix.len() - 1)
        .collect();
    format!("{clean}_{suffix}")
}

fn ok(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_stay_readable() {
        assert_eq!(exposed("github", "create_issue"), "github__create_issue");
    }

    #[test]
    fn odd_or_long_names_are_made_safe_and_stay_distinct() {
        let a = exposed("web", "page.open");
        let b = exposed("web", "page/open");
        for n in [&a, &b] {
            assert!(n.len() <= MAX && n.bytes().all(ok), "{n}");
        }
        assert_ne!(a, b, "the hash keeps sanitized collisions apart");
        let long = exposed("chrome-devtools", &"x".repeat(80));
        assert_eq!(long.len(), MAX);
        assert!(long.starts_with("chrome-devtools__x"));
    }
}
