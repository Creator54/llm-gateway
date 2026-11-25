//! A running stdio MCP server: newline-delimited JSON-RPC over its stdin/stdout.

use super::Server;
use anyhow::{bail, Context};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child as Process, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex as AsyncMutex};

pub const PROTOCOL: &str = "2025-06-18";
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

pub struct Child {
    stdin: AsyncMutex<ChildStdin>,
    pending: Pending,
    next: AtomicU64,
    last_used: Mutex<Instant>,
    // Dropping the handle kills the process (`kill_on_drop`).
    _process: Process,
}

impl Child {
    /// Start `server` and complete the MCP handshake.
    pub async fn start(name: &str, server: &Server) -> anyhow::Result<Arc<Self>> {
        let mut cmd = Command::new(&server.command);
        cmd.args(&server.args)
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for var in ["PATH", "HOME"]
            .iter()
            .copied()
            .chain(server.env.iter().map(String::as_str))
        {
            if let Some(v) = std::env::var_os(var) {
                cmd.env(var, v);
            }
        }
        let mut process = cmd
            .spawn()
            .with_context(|| format!("cannot start `{}`", server.command))?;
        let stdin = process.stdin.take().context("child stdin")?;
        let stdout = process.stdout.take().context("child stdout")?;
        let stderr = process.stderr.take().context("child stderr")?;
        let pending: Pending = Arc::default();
        tokio::spawn(read_replies(BufReader::new(stdout), Arc::clone(&pending)));
        let label = name.to_owned();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(server = %label, "{line}");
            }
        });
        let child = Arc::new(Self {
            stdin: AsyncMutex::new(stdin),
            pending,
            next: AtomicU64::new(1),
            last_used: Mutex::new(Instant::now()),
            _process: process,
        });
        let params = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "gw", "version": env!("CARGO_PKG_VERSION") },
        });
        child.request("initialize", params, SETUP_TIMEOUT).await?;
        child
            .send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;
        Ok(child)
    }

    /// Every tool the server offers, following `nextCursor`.
    pub async fn tools(&self) -> anyhow::Result<Vec<Value>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let page = self.request("tools/list", params, SETUP_TIMEOUT).await?;
            tools.extend(page["tools"].as_array().cloned().unwrap_or_default());
            match page["nextCursor"].as_str() {
                Some(next) if !next.is_empty() && tools.len() < 10_000 => {
                    cursor = Some(next.to_owned())
                }
                _ => return Ok(tools),
            }
        }
    }

    /// Send one request and wait for its result (or its JSON-RPC error as `Err`).
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> anyhow::Result<Value> {
        *self.last_used.lock().unwrap() = Instant::now();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let sent = self
            .send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        if let Err(e) = sent {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        let reply = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => bail!("it exited"),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                bail!("timed out after {}s", timeout.as_secs())
            }
        };
        if let Some(err) = reply.get("error") {
            let msg = err["message"].as_str().unwrap_or("error");
            bail!("{msg}");
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    pub fn idle_for(&self) -> Duration {
        self.last_used.lock().unwrap().elapsed()
    }

    /// Whether the reader still runs; it drops every waiter when stdout closes.
    pub fn alive(&self) -> bool {
        Arc::strong_count(&self.pending) > 1
    }

    async fn send(&self, msg: &Value) -> anyhow::Result<()> {
        let mut line = serde_json::to_vec(msg)?;
        line.push(b'\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(&line).await.context("it stopped reading")?;
        stdin.flush().await.context("it stopped reading")
    }
}

async fn read_replies(stdout: BufReader<tokio::process::ChildStdout>, pending: Pending) {
    let mut lines = stdout.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Server→client requests and notifications are not supported in phase 1.
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if msg.get("method").is_some() {
            continue;
        }
        if let Some(tx) = pending.lock().unwrap().remove(&id) {
            let _ = tx.send(msg);
        }
    }
    // stdout closed: fail everything still waiting.
    pending.lock().unwrap().clear();
}
