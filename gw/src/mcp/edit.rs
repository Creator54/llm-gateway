//! `gw mcp add|rm|enable|disable|allow|deny`: edit `[mcp.servers]`, keeping the file's comments.

use super::valid_name;
use crate::config::Config;
use anyhow::{bail, Context};
use std::path::Path;
use toml_edit::{value, Array, DocumentMut, Item, Table};

pub struct NewServer<'a> {
    pub command: &'a str,
    pub args: &'a [String],
    pub env: &'a [String],
    pub agents: &'a [String],
    pub per_session: bool,
}

pub fn add(path: &Path, name: &str, new: &NewServer) -> anyhow::Result<()> {
    if !valid_name(name) {
        bail!("server name `{name}` must be 1-32 lowercase letters, digits or dashes");
    }
    if new.command.is_empty() {
        bail!("give the server command after `--`");
    }
    let mut doc = read(path)?;
    let servers = servers(&mut doc)?;
    if servers.contains_key(name) {
        bail!("mcp server `{name}` exists; remove it first");
    }
    let mut t = Table::new();
    t.insert("command", value(new.command));
    t.insert("args", value(array(new.args)));
    if !new.env.is_empty() {
        t.insert("env", value(array(new.env)));
    }
    t.insert("agents", value(array(new.agents)));
    if new.per_session {
        t.insert("per_session", value(true));
    }
    servers.insert(name, Item::Table(t));
    write(path, &doc)
}

pub fn remove(path: &Path, name: &str) -> anyhow::Result<()> {
    let mut doc = read(path)?;
    if servers(&mut doc)?.remove(name).is_none() {
        bail!("no mcp server named `{name}`");
    }
    write(path, &doc)
}

pub fn set_disabled(path: &Path, name: &str, disabled: bool) -> anyhow::Result<()> {
    let mut doc = read(path)?;
    let server = server(&mut doc, name)?;
    match disabled {
        true => {
            server.insert("disabled", value(true));
        }
        false => {
            server.remove("disabled");
        }
    }
    write(path, &doc)
}

/// Give `agent` access to each server (`allow = true`) or take it away.
pub fn access(path: &Path, agent: &str, names: &[String], allow: bool) -> anyhow::Result<()> {
    let mut doc = read(path)?;
    for name in names {
        let server = server(&mut doc, name)?;
        let mut agents: Vec<String> = server
            .get("agents")
            .and_then(Item::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if allow && !agents.iter().any(|a| a == agent) {
            agents.push(agent.to_owned());
        }
        if !allow {
            if agents.iter().any(|a| a == "*") && agent != "*" {
                bail!(
                    "`{name}` allows every agent (`*`); list agents explicitly to exclude {agent}"
                );
            }
            agents.retain(|a| a != agent);
        }
        server.insert("agents", value(array(&agents)));
    }
    write(path, &doc)
}

fn array(items: &[String]) -> Array {
    items.iter().map(String::as_str).collect()
}

fn servers(doc: &mut DocumentMut) -> anyhow::Result<&mut Table> {
    let mcp = doc
        .entry("mcp")
        .or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        })
        .as_table_mut()
        .context("`mcp` in the config is not a table")?;
    let servers = mcp
        .entry("servers")
        .or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        })
        .as_table_mut()
        .context("`mcp.servers` in the config is not a table")?;
    Ok(servers)
}

fn server<'a>(doc: &'a mut DocumentMut, name: &str) -> anyhow::Result<&'a mut Table> {
    servers(doc)?
        .get_mut(name)
        .and_then(Item::as_table_mut)
        .with_context(|| format!("no mcp server named `{name}`"))
}

fn read(path: &Path) -> anyhow::Result<DocumentMut> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .parse()
            .with_context(|| format!("{}: not valid TOML", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

/// Refuse to save anything the gateway would fail to load.
fn write(path: &Path, doc: &DocumentMut) -> anyhow::Result<()> {
    let text = doc.to_string();
    toml::from_str::<Config>(&text).context("the edited config would not load")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Rename into place: a running gw reloading mid-write must never see half a file.
    let tmp = path.with_extension(format!("toml.tmp-{}", std::process::id()));
    std::fs::write(&tmp, text).with_context(|| tmp.display().to_string())?;
    if let Ok(meta) = std::fs::metadata(path) {
        std::fs::set_permissions(&tmp, meta.permissions())?;
    }
    std::fs::rename(&tmp, path).with_context(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_allow_deny_disable_remove_keep_the_config_loadable() {
        let dir = std::env::temp_dir().join(format!("gw-mcp-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "# keep me\nlisten = \"127.0.0.1:10204\"\n").unwrap();
        let load = || Config::load(Some(&path)).unwrap().mcp.servers;

        let args = vec!["-y".to_owned(), "x@1".to_owned()];
        let new = NewServer {
            command: "npx",
            args: &args,
            env: &["TOKEN".to_owned()],
            agents: &[],
            per_session: true,
        };
        add(&path, "web", &new).unwrap();
        assert!(add(&path, "web", &new).is_err(), "no silent overwrite");
        assert!(add(&path, "Bad_Name", &new).is_err());
        let s = &load()["web"];
        assert_eq!(
            (s.command.as_str(), s.args.clone(), s.per_session),
            ("npx", args, true)
        );
        assert!(!s.allows("pi"), "added servers start with no agents");

        access(&path, "pi", &["web".to_owned()], true).unwrap();
        access(&path, "pi", &["web".to_owned()], true).unwrap();
        assert_eq!(load()["web"].agents, ["pi"]);
        access(&path, "pi", &["web".to_owned()], false).unwrap();
        assert!(load()["web"].agents.is_empty());
        assert!(access(&path, "pi", &["nope".to_owned()], true).is_err());

        set_disabled(&path, "web", true).unwrap();
        assert!(load()["web"].disabled);
        set_disabled(&path, "web", false).unwrap();
        assert!(!load()["web"].disabled);

        remove(&path, "web").unwrap();
        assert!(load().is_empty());
        assert!(remove(&path, "web").is_err());
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("# keep me"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
