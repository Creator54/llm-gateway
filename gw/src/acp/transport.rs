//! Bounded ACP JSON-RPC transport. It owns no process and grants no agent tools.
//! The process owner must cancel/reap the subprocess when this transport closes.
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot},
};

const MAX_FRAME: usize = 1024 * 1024;
const MAX_PENDING: usize = 32;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
type Answer = oneshot::Sender<Result<Value>>;
struct Command {
    method: String,
    params: Value,
    answer: Answer,
}

pub struct Transport {
    requests: mpsc::Sender<Command>,
    updates: mpsc::Receiver<Value>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Transport {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Transport {
    /// Reader and writer must belong to the same isolated agent session.
    pub fn connect<R, W>(reader: R, writer: W) -> Self
    where
        R: AsyncBufRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (requests, rx) = mpsc::channel(MAX_PENDING);
        let (updates_tx, updates) = mpsc::channel(MAX_PENDING);
        let task = tokio::spawn(async move {
            // Errors intentionally omit remote payloads, which can contain caller data.
            let _ = run(reader, writer, rx, updates_tx).await;
        });
        Self {
            requests,
            updates,
            task,
        }
    }
    /// A timed-out prompt is ambiguous; its conversation must not be replayed.
    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let (answer, receive) = oneshot::channel();
        let command = Command {
            method: method.into(),
            params,
            answer,
        };
        tokio::time::timeout(timeout, async {
            self.requests
                .try_send(command)
                .context("ACP request queue full or closed")?;
            receive.await.context("ACP transport closed")?
        })
        .await
        .context("ACP request deadline exceeded")?
    }
    pub async fn next_update(&mut self) -> Option<Value> {
        self.updates.recv().await
    }
}

async fn frame<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            bail!("ACP stdout closed");
        }
        let n = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or(available.len(), |i| i + 1);
        if bytes.len() + n > MAX_FRAME {
            bail!("ACP frame limit exceeded");
        }
        let done = available[n - 1] == b'\n';
        bytes.extend_from_slice(&available[..n]);
        reader.consume(n);
        if done {
            return Ok(bytes);
        }
    }
}
async fn send<W: AsyncWrite + Unpin>(writer: &mut W, message: Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(&message)?;
    if bytes.len() >= MAX_FRAME {
        bail!("ACP outbound frame limit exceeded");
    }
    bytes.push(b'\n');
    tokio::time::timeout(WRITE_TIMEOUT, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .context("ACP write deadline exceeded")??;
    Ok(())
}
async fn run<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    mut reader: R,
    mut writer: W,
    mut requests: mpsc::Receiver<Command>,
    updates: mpsc::Sender<Value>,
) -> Result<()> {
    let mut pending: HashMap<u64, Answer> = HashMap::new();
    let mut next_id = 0u64;
    // Keep a single read future alive across incoming commands: dropping a partially
    // completed frame read would discard bytes already consumed from stdout.
    let mut read = Box::pin(frame(&mut reader));
    loop {
        tokio::select! {
            command = requests.recv() => {
                let Some(command) = command else { return Ok(()); };
                pending.retain(|_, answer| !answer.is_closed());
                if pending.len() >= MAX_PENDING {
                    let _ = command.answer.send(Err(anyhow::anyhow!("ACP pending request limit exceeded")));
                    continue;
                }
                if command.answer.is_closed() { continue; }
                next_id = next_id.checked_add(1).context("ACP request ID exhausted")?;
                send(&mut writer, json!({"jsonrpc":"2.0","id":next_id,"method":command.method,"params":command.params})).await?;
                pending.insert(next_id, command.answer);
            }
            bytes = &mut read => {
                let bytes = bytes?;
                drop(read);
                read = Box::pin(frame(&mut reader));
                let message: Value = serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("malformed ACP JSON"))?;
                if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") { bail!("invalid ACP protocol envelope"); }
                if let Some(method) = message.get("method").and_then(Value::as_str) {
                    if let Some(id) = message.get("id") {
                        // Permission responses are ACP results, not MCP tool execution.
                        let response = if method == "session/request_permission" {
                            json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}})
                        } else {
                            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"client capability unavailable"}})
                        };
                        send(&mut writer,response).await?;
                    } else if method == "session/update" {
                        updates.try_send(message.get("params").cloned().unwrap_or(Value::Null)).context("ACP update queue full or closed")?;
                    }
                } else {
                    let id = message.get("id").and_then(Value::as_u64).context("invalid ACP response ID")?;
                    // Late responses for expired requests are harmless, never a new action.
                    if let Some(answer) = pending.remove(&id) {
                        let result = if message.get("error").is_some() { Err(anyhow::anyhow!("ACP remote request failed")) }
                            else { message.get("result").cloned().context("missing ACP response result") };
                        let _ = answer.send(result);
                    }
                }
            }
        }
    }
}
