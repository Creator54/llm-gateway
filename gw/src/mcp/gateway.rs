//! The `/mcp` endpoint: per-agent auth, sessions, tool lists from cache, calls proxied to children.

use super::child::{Child, PROTOCOL};
use super::{names, tokens, Server};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const SHARED_IDLE: Duration = Duration::from_secs(600);
const SESSION_IDLE: Duration = Duration::from_secs(24 * 3600);
/// A session's own servers (a browser) are stopped sooner than the session is forgotten.
const SESSION_CHILD_IDLE: Duration = Duration::from_secs(1800);
const TOOLS_FILE: &str = "mcp-tools.json";
const VERSIONS: [&str; 2] = ["2025-06-18", "2025-03-26"];
pub const SESSION_HEADER: &str = "mcp-session-id";

pub struct McpGateway {
    config_path: PathBuf,
    state_dir: PathBuf,
    inner: Mutex<Inner>,
    /// One lock per server name, so two first calls do not start the same server twice
    /// and a slow server does not hold up the others.
    starting: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

#[derive(Default)]
struct Inner {
    servers: BTreeMap<String, Server>,
    config_mtime: Option<SystemTime>,
    sessions: HashMap<String, Session>,
    shared: HashMap<String, Arc<Child>>,
}

struct Session {
    agent: String,
    last_seen: Instant,
    children: HashMap<String, Arc<Child>>,
}

/// One tool as an agent sees it.
struct Exposed {
    name: String,
    server: String,
    tool: String,
    def: Value,
}

impl McpGateway {
    pub fn new(
        config_path: PathBuf,
        state_dir: PathBuf,
        servers: BTreeMap<String, Server>,
    ) -> Self {
        let config_mtime = mtime(&config_path);
        Self {
            config_path,
            state_dir,
            inner: Mutex::new(Inner {
                servers,
                config_mtime,
                ..Inner::default()
            }),
            starting: Mutex::default(),
        }
    }

    /// Handle one POST to `/mcp`.
    pub async fn post(&self, headers: &HeaderMap, body: &[u8]) -> Response {
        if let Some(denied) = foreign_origin(headers) {
            return denied;
        }
        let Some(agent) = self.agent(headers) else {
            return (StatusCode::UNAUTHORIZED, "missing or unknown MCP token").into_response();
        };
        self.reload();
        let msg: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return rpc_error(Value::Null, -32700, "parse error"),
        };
        if msg.is_array() {
            return rpc_error(Value::Null, -32600, "batches are not supported");
        }
        let method = msg["method"].as_str().unwrap_or_default();
        let Some(id) = msg.get("id").cloned() else {
            // Notifications and client replies need no answer.
            return StatusCode::ACCEPTED.into_response();
        };
        if method == "initialize" {
            return self.initialize(&agent, id, &msg["params"]);
        }
        let session = match headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok()) {
            Some(s) => s.to_owned(),
            None => return (StatusCode::BAD_REQUEST, "missing Mcp-Session-Id").into_response(),
        };
        if !self.touch(&session, &agent) {
            return (
                StatusCode::NOT_FOUND,
                "unknown MCP session; initialize again",
            )
                .into_response();
        }
        match method {
            "ping" => rpc_result(id, json!({})),
            "tools/list" => {
                let tools = self.exposed(&agent, &session).await;
                let defs: Vec<Value> = tools.into_iter().map(|t| t.def).collect();
                rpc_result(id, json!({ "tools": defs }))
            }
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or_default();
                let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
                rpc_result(id, self.call(&agent, &session, name, args).await)
            }
            _ => rpc_error(id, -32601, &format!("method `{method}` is not supported")),
        }
    }

    /// Handle DELETE `/mcp`: end the session and stop its own children.
    pub fn delete(&self, headers: &HeaderMap) -> Response {
        let Some(agent) = self.agent(headers) else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        let session = headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok());
        let mut inner = self.inner.lock().unwrap();
        match session.and_then(|s| inner.sessions.get(s).map(|x| (s, x.agent == agent))) {
            Some((s, true)) => {
                let s = s.to_owned();
                inner.sessions.remove(&s);
                StatusCode::NO_CONTENT.into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    /// Stop idle shared children and forget stale sessions.
    pub fn sweep(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .shared
            .retain(|_, c| c.alive() && c.idle_for() < SHARED_IDLE);
        inner
            .sessions
            .retain(|_, s| s.last_seen.elapsed() < SESSION_IDLE);
        for session in inner.sessions.values_mut() {
            session
                .children
                .retain(|_, c| c.alive() && c.idle_for() < SESSION_CHILD_IDLE);
        }
    }

    fn agent(&self, headers: &HeaderMap) -> Option<String> {
        let token = headers
            .get(header::AUTHORIZATION)?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?;
        let known = tokens::load(&self.state_dir)
            .inspect_err(|e| tracing::warn!("mcp tokens: {e:#}"))
            .ok()?;
        tokens::agent_of(&known, token.trim()).map(str::to_owned)
    }

    /// Pick up `[mcp]` edits from the CLI; stop children whose server changed or left.
    fn reload(&self) {
        let now = mtime(&self.config_path);
        let mut inner = self.inner.lock().unwrap();
        if now == inner.config_mtime {
            return;
        }
        let servers = match crate::config::Config::load(Some(&self.config_path)) {
            Ok(cfg) => cfg.mcp.servers,
            Err(e) => {
                // Keep the mtime unseen so the next request retries the load.
                tracing::warn!("mcp config reload failed, keeping the old servers: {e:#}");
                return;
            }
        };
        inner.config_mtime = now;
        let old = std::mem::replace(&mut inner.servers, servers);
        let stale: Vec<String> = old
            .iter()
            .filter(|(name, s)| {
                inner
                    .servers
                    .get(*name)
                    .is_none_or(|n| n.disabled || n.fingerprint() != s.fingerprint())
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in &stale {
            inner.shared.remove(name);
            for session in inner.sessions.values_mut() {
                session.children.remove(name);
            }
        }
        tracing::info!(
            servers = inner.servers.len(),
            stopped = stale.len(),
            "mcp config reloaded"
        );
    }

    fn initialize(&self, agent: &str, id: Value, params: &Value) -> Response {
        let asked = params["protocolVersion"].as_str().unwrap_or_default();
        let version = VERSIONS
            .into_iter()
            .find(|v| *v == asked)
            .unwrap_or(PROTOCOL);
        let session = match crate::login::pkce::random_bytes(16) {
            Ok(b) => b.iter().map(|x| format!("{x:02x}")).collect::<String>(),
            Err(e) => return rpc_error(id, -32603, &format!("{e:#}")),
        };
        self.inner.lock().unwrap().sessions.insert(
            session.clone(),
            Session {
                agent: agent.to_owned(),
                last_seen: Instant::now(),
                children: HashMap::new(),
            },
        );
        let result = json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "gw", "version": env!("CARGO_PKG_VERSION") },
        });
        let mut response = rpc_result(id, result);
        if let Ok(v) = HeaderValue::from_str(&session) {
            response.headers_mut().insert(SESSION_HEADER, v);
        }
        response
    }

    /// Refresh the session's clock; false when it is unknown or belongs to another agent.
    fn touch(&self, session: &str, agent: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        match inner.sessions.get_mut(session) {
            Some(s) if s.agent == agent => {
                s.last_seen = Instant::now();
                true
            }
            _ => false,
        }
    }

    /// Tools `agent` may use, in a stable order (server, then tool) for prompt caching.
    async fn exposed(&self, agent: &str, session: &str) -> Vec<Exposed> {
        let servers = self.inner.lock().unwrap().servers.clone();
        let mut out = Vec::new();
        for (name, server) in servers.iter().filter(|(_, s)| s.allows(agent)) {
            let tools = match self.tools_of(name, server, session).await {
                Ok(tools) => tools,
                Err(e) => {
                    tracing::warn!(server = %name, "mcp tools unavailable: {e:#}");
                    continue;
                }
            };
            out.extend(expose(name, server, tools));
        }
        out
    }

    /// Allowed tools from the cache only, for suggestions; never starts anything.
    fn exposed_cached(&self, agent: &str) -> Vec<Exposed> {
        let servers = self.inner.lock().unwrap().servers.clone();
        servers
            .iter()
            .filter(|(_, s)| s.allows(agent))
            .filter_map(|(n, s)| Some(expose(n, s, cached(&self.state_dir, n, &s.fingerprint())?)))
            .flatten()
            .collect()
    }

    /// A server's tools: from the cache when its fingerprint matches, else from a started child.
    async fn tools_of(
        &self,
        name: &str,
        server: &Server,
        session: &str,
    ) -> anyhow::Result<Vec<Value>> {
        let print = server.fingerprint();
        if let Some(tools) = cached(&self.state_dir, name, &print) {
            return Ok(tools);
        }
        let child = self.child(name, server, session).await?;
        let tools = child.tools().await?;
        store(&self.state_dir, name, &print, &tools);
        Ok(tools)
    }

    async fn call(&self, agent: &str, session: &str, name: &str, args: Value) -> Value {
        // Exposed names start with `<server>__` (server names are already safe and short),
        // so only that server's tools are needed; other servers stay asleep.
        let owner = self
            .inner
            .lock()
            .unwrap()
            .servers
            .iter()
            .find(|(s, _)| name.starts_with(&format!("{s}__")))
            .map(|(s, server)| (s.clone(), server.clone()));
        let tools = match &owner {
            Some((s, server)) if server.allows(agent) => {
                match self.tools_of(s, server, session).await {
                    Ok(tools) => expose(s, server, tools),
                    Err(e) => {
                        return tool_error(&format!(
                            "server {s} is unavailable ({e:#}); try again or use another tool"
                        ))
                    }
                }
            }
            _ => Vec::new(),
        };
        let Some(hit) = tools.iter().find(|t| t.name == name) else {
            let allowed = self.exposed_cached(agent);
            return tool_error(&self.why_missing(agent, name, &allowed));
        };
        let server = owner.expect("hit implies owner").1;
        let reply = async {
            let child = self.child(&hit.server, &server, session).await?;
            let params = json!({ "name": hit.tool, "arguments": args });
            child.request("tools/call", params, CALL_TIMEOUT).await
        };
        match reply.await {
            Ok(result) => result,
            Err(e) if e.is::<super::child::RpcError>() => {
                tool_error(&format!("{} failed: {e:#}", hit.name))
            }
            Err(e) => tool_error(&format!(
                "server {} is unavailable ({e:#}); try again or use another tool",
                hit.server
            )),
        }
    }

    /// Explain a name the agent cannot call: blocked for it, or unknown with close matches.
    fn why_missing(&self, agent: &str, name: &str, allowed: &[Exposed]) -> String {
        let servers = self.inner.lock().unwrap().servers.clone();
        // Only the agent's own servers: naming a tool elsewhere must not confirm it exists.
        for (server_name, server) in servers.iter().filter(|(_, s)| s.allows(agent)) {
            let Some(tools) = cached(&self.state_dir, server_name, &server.fingerprint()) else {
                continue;
            };
            for tool in tools {
                let tool_name = tool["name"].as_str().unwrap_or_default();
                if names::exposed(server_name, tool_name) == name {
                    return format!("`{name}` is not allowed for agent {agent}");
                }
            }
        }
        let needle = name.rsplit("__").next().unwrap_or(name);
        let close: Vec<&str> = allowed
            .iter()
            .filter(|t| !needle.is_empty() && (t.name.contains(needle) || needle.contains(&t.tool)))
            .map(|t| t.name.as_str())
            .take(3)
            .collect();
        match close.is_empty() {
            true => format!("unknown tool `{name}`"),
            false => format!("unknown tool `{name}`; did you mean {}?", close.join(", ")),
        }
    }

    /// The live child for this server: the session's own, or the shared one; started if needed.
    async fn child(
        &self,
        name: &str,
        server: &Server,
        session: &str,
    ) -> anyhow::Result<Arc<Child>> {
        if let Some(c) = self.live(name, server, session) {
            return Ok(c);
        }
        let lock = Arc::clone(
            self.starting
                .lock()
                .unwrap()
                .entry(name.to_owned())
                .or_default(),
        );
        let _guard = lock.lock().await;
        if let Some(c) = self.live(name, server, session) {
            return Ok(c);
        }
        let started = Instant::now();
        let child = Child::start(name, server).await?;
        tracing::info!(server = %name, ms = started.elapsed().as_millis() as u64, "mcp server started");
        let mut inner = self.inner.lock().unwrap();
        // A reload while it started may have changed or dropped the server; serve this one
        // call, but do not keep a process for a config that is gone.
        let current = inner.servers.get(name).map(Server::fingerprint);
        if current.as_deref() != Some(server.fingerprint().as_str()) {
            return Ok(child);
        }
        if server.per_session {
            if let Some(s) = inner.sessions.get_mut(session) {
                s.children.insert(name.to_owned(), Arc::clone(&child));
            }
        } else {
            inner.shared.insert(name.to_owned(), Arc::clone(&child));
        }
        Ok(child)
    }

    fn live(&self, name: &str, server: &Server, session: &str) -> Option<Arc<Child>> {
        let mut inner = self.inner.lock().unwrap();
        let slot = match server.per_session {
            true => inner.sessions.get_mut(session)?.children.get(name).cloned(),
            false => inner.shared.get(name).cloned(),
        }?;
        if slot.alive() {
            return Some(slot);
        }
        match server.per_session {
            true => {
                if let Some(s) = inner.sessions.get_mut(session) {
                    s.children.remove(name);
                }
            }
            false => {
                inner.shared.remove(name);
            }
        }
        None
    }
}

fn expose(server_name: &str, server: &Server, tools: Vec<Value>) -> Vec<Exposed> {
    let mut out: Vec<Exposed> = tools
        .into_iter()
        .filter_map(|mut def| {
            let tool = def["name"].as_str()?.to_owned();
            if server.denies(&tool) {
                return None;
            }
            let name = names::exposed(server_name, &tool);
            def["name"] = json!(name);
            Some(Exposed {
                name,
                server: server_name.to_owned(),
                tool,
                def,
            })
        })
        .collect();
    out.sort_by(|a, b| a.tool.cmp(&b.tool));
    out
}

/// Cached tool list for a server, valid only while its fingerprint matches.
pub fn cached(state_dir: &Path, name: &str, print: &str) -> Option<Vec<Value>> {
    let all = read_cache(state_dir);
    let entry = all.get(name)?;
    (entry["fingerprint"] == print)
        .then(|| entry["tools"].as_array().cloned())
        .flatten()
}

pub fn store(state_dir: &Path, name: &str, print: &str, tools: &[Value]) {
    let mut all = read_cache(state_dir);
    all.insert(
        name.to_owned(),
        json!({ "fingerprint": print, "tools": tools }),
    );
    write_cache(state_dir, &all);
}

/// Drop cached tool lists: one server's, or all of them.
pub fn forget(state_dir: &Path, name: Option<&str>) -> usize {
    let mut all = read_cache(state_dir);
    let before = all.len();
    match name {
        Some(n) => {
            all.remove(n);
        }
        None => all.clear(),
    }
    write_cache(state_dir, &all);
    before - all.len()
}

/// Tool count per server, for `gw mcp list`.
pub fn cached_counts(state_dir: &Path) -> BTreeMap<String, usize> {
    read_cache(state_dir)
        .into_iter()
        .map(|(k, v)| (k, v["tools"].as_array().map_or(0, Vec::len)))
        .collect()
}

fn read_cache(state_dir: &Path) -> BTreeMap<String, Value> {
    std::fs::read(state_dir.join(TOOLS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_cache(state_dir: &Path, all: &BTreeMap<String, Value>) {
    let path = state_dir.join(TOOLS_FILE);
    let saved = serde_json::to_vec(all)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::creds::write_private(&path, &bytes));
    if let Err(e) = saved {
        tracing::warn!("cannot save {}: {e:#}", path.display());
    }
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Browsers send Origin; only a local page may reach a local MCP endpoint (DNS rebinding).
fn foreign_origin(headers: &HeaderMap) -> Option<Response> {
    let origin = headers.get(header::ORIGIN)?.to_str().unwrap_or("bad");
    let authority = origin
        .split_once("://")
        .map_or(origin, |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    match matches!(host, "localhost" | "127.0.0.1" | "::1") {
        true => None,
        false => Some(
            (
                StatusCode::FORBIDDEN,
                "cross-origin MCP requests are refused",
            )
                .into_response(),
        ),
    }
}

fn tool_error(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

fn rpc_result(id: Value, result: Value) -> Response {
    json_response(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    json_response(
        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    )
}

fn json_response(body: Value) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::ORIGIN, HeaderValue::from_str(value).unwrap());
        h
    }

    #[test]
    fn only_local_origins_pass() {
        for ok in [
            "http://localhost:3000",
            "http://127.0.0.1",
            "http://[::1]:8080",
        ] {
            assert!(foreign_origin(&origin(ok)).is_none(), "{ok}");
        }
        for bad in [
            "https://evil.example",
            "http://[2001:db8::1]",
            "http://127.0.0.1.evil.example",
            "null",
        ] {
            assert!(foreign_origin(&origin(bad)).is_some(), "{bad}");
        }
        assert!(
            foreign_origin(&HeaderMap::new()).is_none(),
            "non-browser clients send no Origin"
        );
    }
}
