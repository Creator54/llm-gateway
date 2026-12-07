//! A running stdio MCP server: newline-delimited JSON-RPC over its stdin/stdout.

use super::Server;
use anyhow::{bail, Context};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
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
    stdin: Arc<AsyncMutex<ChildStdin>>,
    pending: Pending,
    next: AtomicU64,
    last_used: Mutex<Instant>,
    process: Process,
}

impl Drop for Child {
    // `npx` and `docker run` leave grandchildren; the server runs in its own process group.
    fn drop(&mut self) {
        if let Some(pid) = self.process.id() {
            // SAFETY: plain syscall on a group this process created.
            unsafe {
                libc::killpg(pid as libc::pid_t, libc::SIGTERM);
            }
        }
    }
}

/// Removes a request's waiter if its future is dropped (client went away, timeout).
struct Waiter<'a>(&'a Pending, u64);

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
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
            .process_group(0)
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
        let stdin = Arc::new(AsyncMutex::new(stdin));
        tokio::spawn(read_replies(
            BufReader::new(stdout),
            Arc::clone(&pending),
            Arc::clone(&stdin),
        ));
        // Drain stderr so a chatty server never blocks; its text may echo tool arguments, so
        // only the line count is kept.
        let label = name.to_owned();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut n = 0u64;
            while let Ok(Some(_)) = lines.next_line().await {
                n += 1;
            }
            tracing::debug!(server = %label, stderr_lines = n, "mcp server exited");
        });
        let child = Arc::new(Self {
            stdin,
            pending,
            next: AtomicU64::new(1),
            last_used: Mutex::new(Instant::now()),
            process,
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
        let mut seen = HashSet::new();
        let deadline = tokio::time::Instant::now() + SETUP_TIMEOUT;
        for _ in 0..100 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let page = tokio::time::timeout_at(
                deadline,
                self.request("tools/list", params, SETUP_TIMEOUT),
            )
            .await
            .context("tool discovery deadline exceeded")??;
            tools.extend(page["tools"].as_array().cloned().unwrap_or_default());
            anyhow::ensure!(tools.len() <= 10_000, "tool discovery limit exceeded");
            match page["nextCursor"].as_str() {
                Some(next) if !next.is_empty() => {
                    anyhow::ensure!(
                        seen.insert(next.to_owned()),
                        "repeated tool discovery cursor"
                    );
                    cursor = Some(next.to_owned());
                }
                _ => return Ok(tools),
            }
        }
        bail!("tool discovery page limit exceeded")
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
        if !self.alive() {
            bail!("it exited");
        }
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let _waiter = Waiter(&self.pending, id);
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        let reply = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => bail!("it exited"),
            Err(_) => bail!("timed out after {}s", timeout.as_secs()),
        };
        if let Some(err) = reply.get("error") {
            let msg = err["message"].as_str().unwrap_or("error");
            return Err(RpcError(msg.to_owned()).into());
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
        write_line(&self.stdin, msg).await
    }
}

/// The server answered with a JSON-RPC error: it is up, the call itself failed.
#[derive(Debug)]
pub struct RpcError(pub String);

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RpcError {}

async fn write_line(stdin: &AsyncMutex<ChildStdin>, msg: &Value) -> anyhow::Result<()> {
    let mut line = serde_json::to_vec(msg)?;
    line.push(b'\n');
    let mut stdin = stdin.lock().await;
    stdin.write_all(&line).await.context("it stopped reading")?;
    stdin.flush().await.context("it stopped reading")
}

async fn read_replies(
    stdout: BufReader<tokio::process::ChildStdout>,
    pending: Pending,
    stdin: Arc<AsyncMutex<ChildStdin>>,
) {
    let mut lines = stdout.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if msg.get("method").is_some() {
            // Server→client requests (sampling, roots, ping) are unsupported; say so rather
            // than leave the server waiting. Notifications need no answer.
            if let Some(id) = msg.get("id") {
                let reply = match msg["method"].as_str() {
                    Some("ping") => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    _ => {
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not supported by gw" } })
                    }
                };
                let _ = write_line(&stdin, &reply).await;
            }
            continue;
        }
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if let Some(tx) = pending.lock().unwrap().remove(&id) {
            let _ = tx.send(msg);
        }
    }
    // stdout closed: fail everything still waiting.
    pending.lock().unwrap().clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn discovery_rejects_repeating_and_unbounded_cursors() {
        for repeat in [true, false] {
            let script = format!(
                r#"
import sys,json
n=0
for line in sys.stdin:
 q=json.loads(line)
 if 'id' not in q: continue
 if q['method']=='initialize': r={{'protocolVersion':'2025-06-18','capabilities':{{}}}}
 else:
  n+=1
  r={{'tools':[], 'nextCursor': 'same' if {repeat} else str(n)}}
 print(json.dumps({{'jsonrpc':'2.0','id':q['id'],'result':r}}),flush=True)
"#,
                repeat = if repeat { "True" } else { "False" }
            );
            let server = Server {
                command: "python3".into(),
                args: vec!["-c".into(), script],
                ..Server::default()
            };
            let child = Child::start("pagination", &server).await.unwrap();
            let error = tokio::time::timeout(Duration::from_secs(5), child.tools())
                .await
                .unwrap()
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(if repeat { "repeated" } else { "page limit" }),
                "{error}"
            );
        }
    }
}
