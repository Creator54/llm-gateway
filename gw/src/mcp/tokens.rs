//! Per-agent MCP tokens. Only SHA-256 hashes are stored, in `<state_dir>/mcp-tokens.json` (0600).

use anyhow::Context;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const FILE: &str = "mcp-tokens.json";

pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

/// Agent name → hex SHA-256 of its token.
pub fn load(state_dir: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    match std::fs::read(path(state_dir)) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("mcp-tokens.json is not valid"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e).context(path(state_dir).display().to_string()),
    }
}

fn save(state_dir: &Path, tokens: &BTreeMap<String, String>) -> anyhow::Result<()> {
    crate::creds::write_private(&path(state_dir), &serde_json::to_vec_pretty(tokens)?)
}

pub fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Create or replace `agent`'s token; returns the token, which is never stored.
pub fn issue(state_dir: &Path, agent: &str) -> anyhow::Result<String> {
    if !super::valid_name(agent) {
        anyhow::bail!("agent name `{agent}` must be lowercase letters, digits or dashes");
    }
    let token = format!(
        "gwm_{}",
        crate::login::pkce::b64url(&crate::login::pkce::random_bytes(32)?)
    );
    let mut tokens = load(state_dir)?;
    tokens.insert(agent.to_owned(), hash(&token));
    save(state_dir, &tokens)?;
    Ok(token)
}

pub fn revoke(state_dir: &Path, agent: &str) -> anyhow::Result<()> {
    let mut tokens = load(state_dir)?;
    if tokens.remove(agent).is_none() {
        anyhow::bail!("no MCP token for `{agent}`");
    }
    save(state_dir, &tokens)
}

/// The agent a presented token belongs to.
pub fn agent_of<'a>(tokens: &'a BTreeMap<String, String>, token: &str) -> Option<&'a str> {
    let presented = hash(token);
    tokens
        .iter()
        .find(|(_, h)| same(h.as_bytes(), presented.as_bytes()))
        .map(|(agent, _)| agent.as_str())
}

/// Compare without stopping at the first differing byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn issue_verify_rotate_revoke() {
        let dir = std::env::temp_dir().join(format!("gw-mcp-tokens-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = issue(&dir, "pi").unwrap();
        let text = std::fs::read_to_string(path(&dir)).unwrap();
        assert!(!text.contains(&first), "the token itself is never stored");
        let mode = std::fs::metadata(path(&dir)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let tokens = load(&dir).unwrap();
        assert_eq!(agent_of(&tokens, &first), Some("pi"));
        assert_eq!(agent_of(&tokens, "gwm_wrong"), None);

        let second = issue(&dir, "pi").unwrap();
        let tokens = load(&dir).unwrap();
        assert_eq!(
            agent_of(&tokens, &first),
            None,
            "rotation retires the old token"
        );
        assert_eq!(agent_of(&tokens, &second), Some("pi"));

        revoke(&dir, "pi").unwrap();
        assert!(load(&dir).unwrap().is_empty());
        assert!(revoke(&dir, "pi").is_err());
        assert!(issue(&dir, "Bad Name").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
