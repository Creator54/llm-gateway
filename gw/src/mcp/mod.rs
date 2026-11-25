//! One MCP endpoint (`/mcp`) for every agent: gw runs the real stdio servers and decides,
//! per agent token, which servers and tools each agent sees.

pub mod child;
pub mod edit;
pub mod gateway;
pub mod names;
pub mod tokens;

use serde::Deserialize;
use std::collections::BTreeMap;

/// The `[mcp]` table of the config.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Mcp {
    pub servers: BTreeMap<String, Server>,
}

/// One stdio MCP server gw starts on demand.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub command: String,
    pub args: Vec<String>,
    /// Variable names forwarded from gw's environment; the child sees only these, PATH and HOME.
    pub env: Vec<String>,
    /// Agents that may use it. Empty means nobody; `*` means every agent.
    pub agents: Vec<String>,
    /// Tool names (as the server names them) hidden from and refused to every agent.
    pub deny_tools: Vec<String>,
    /// One process per MCP session, for servers that keep state (a browser, a shell).
    pub per_session: bool,
    pub disabled: bool,
}

impl Server {
    pub fn allows(&self, agent: &str) -> bool {
        !self.disabled && self.agents.iter().any(|a| a == "*" || a == agent)
    }

    pub fn denies(&self, tool: &str) -> bool {
        self.deny_tools.iter().any(|t| t == tool)
    }

    /// Changes when anything that affects the process or its tools changes.
    pub fn fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for part in std::iter::once(&self.command)
            .chain(&self.args)
            .chain(std::iter::once(&String::from("\0env")))
            .chain(&self.env)
        {
            h.update(part.as_bytes());
            h.update([0]);
        }
        h.finalize()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// `chrome-devtools`, `github`: lowercase, digits and dashes, starting alphanumeric.
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=32).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_parse_and_deny_by_default() {
        let cfg: crate::config::Config = toml::from_str(
            r#"
            [mcp.servers.web]
            command = "npx"
            args = ["-y", "x"]
            [mcp.servers.gh]
            command = "docker"
            agents = ["pi"]
            deny_tools = ["delete_repo"]
            [mcp.servers.all]
            command = "x"
            agents = ["*"]
            disabled = true
            "#,
        )
        .unwrap();
        let s = &cfg.mcp.servers;
        assert!(!s["web"].allows("pi"), "no agents listed means nobody");
        assert!(s["gh"].allows("pi") && !s["gh"].allows("codex"));
        assert!(s["gh"].denies("delete_repo"));
        assert!(!s["all"].allows("pi"), "disabled hides it from everyone");
    }

    #[test]
    fn unknown_server_keys_are_rejected() {
        let bad = toml::from_str::<crate::config::Config>("[mcp.servers.x]\ncommand='a'\ntypo=1");
        assert!(bad.is_err());
    }

    #[test]
    fn names_and_fingerprints() {
        assert!(valid_name("chrome-devtools") && valid_name("a1"));
        assert!(!valid_name("-x") && !valid_name("A") && !valid_name("a_b") && !valid_name(""));
        let a = Server {
            command: "npx".into(),
            args: vec!["a".into()],
            ..Default::default()
        };
        let mut b = a.clone();
        b.agents = vec!["pi".into()];
        assert_eq!(
            a.fingerprint(),
            b.fingerprint(),
            "access is not part of the process"
        );
        b.args = vec!["b".into()];
        assert_ne!(a.fingerprint(), b.fingerprint());
    }
}
