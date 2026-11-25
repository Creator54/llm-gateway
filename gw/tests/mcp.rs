//! `/mcp` end to end: a fake stdio MCP server behind gw, reached with per-agent tokens.

use gw::config::Config;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const FAKE: &str = r#"
import json, sys
open(sys.argv[1], "a").write("start\n")
for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg:
        continue
    m, i = msg["method"], msg["id"]
    if m == "initialize":
        r = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake"}}
    elif m == "tools/list":
        r = {"tools": [
            {"name": "echo", "description": "echo args", "inputSchema": {"type": "object"}},
            {"name": "wipe", "description": "dangerous", "inputSchema": {"type": "object"}},
            {"name": "add", "description": "a+b", "inputSchema": {"type": "object"}},
        ]}
    elif m == "tools/call":
        p = msg["params"]
        if p["name"] == "echo":
            r = {"content": [{"type": "text", "text": json.dumps(p["arguments"], sort_keys=True)}]}
        elif p["name"] == "add":
            r = {"content": [{"type": "text", "text": str(p["arguments"]["a"] + p["arguments"]["b"])}]}
        else:
            r = {"content": [{"type": "text", "text": "wiped"}]}
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": i, "error": {"code": -32601, "message": "no"}}), flush=True)
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": i, "result": r}), flush=True)
"#;

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "gw-mcp-e2e-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_config(path: &Path, script: &Path, counter: &Path, agents: &str, extra: &str) {
    std::fs::write(
        path,
        format!(
            "[mcp.servers.fake]\ncommand = \"python3\"\nargs = [{:?}, {:?}]\nagents = {agents}\ndeny_tools = [\"wipe\"]\n{extra}",
            script.display().to_string(),
            counter.display().to_string()
        ),
    )
    .unwrap();
}

async fn serve(cfg: Config) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = gw::server::serve(listener, cfg).await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    format!("http://{addr}/mcp")
}

struct Agent {
    url: String,
    token: String,
    session: Option<String>,
}

impl Agent {
    async fn rpc(&mut self, method: &str, params: Value) -> (u16, Value) {
        let mut req = reqwest::Client::new()
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("content-type", "application/json")
            .body(
                json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
                    .to_string(),
            );
        if let Some(s) = &self.session {
            req = req.header("mcp-session-id", s);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        if let Some(s) = resp.headers().get("mcp-session-id") {
            self.session = Some(s.to_str().unwrap().to_owned());
        }
        let text = resp.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    async fn init(&mut self) {
        let (status, body) = self
            .rpc(
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["result"]["serverInfo"]["name"], "gw");
        assert!(self.session.is_some(), "initialize issues a session id");
    }

    async fn tool_names(&mut self) -> Vec<String> {
        let (_, body) = self.rpc("tools/list", json!({})).await;
        body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn starts(counter: &Path) -> usize {
    std::fs::read_to_string(counter).map_or(0, |s| s.lines().count())
}

#[tokio::test]
async fn agents_see_only_their_servers_and_calls_are_proxied() {
    let d = dir();
    let (script, counter, config) = (d.join("fake.py"), d.join("starts"), d.join("config.toml"));
    std::fs::write(&script, FAKE).unwrap();
    write_config(&config, &script, &counter, "[\"pi\"]", "");
    let cfg = Config {
        state_dir: d.clone(),
        ..Config::load(Some(&config)).unwrap()
    };
    let pi_token = gw::mcp::tokens::issue(&d, "pi").unwrap();
    let codex_token = gw::mcp::tokens::issue(&d, "codex").unwrap();
    let url = serve(cfg).await;

    // No token, or a wrong one, gets nothing.
    let mut stranger = Agent {
        url: url.clone(),
        token: "gwm_nope".into(),
        session: None,
    };
    assert_eq!(stranger.rpc("initialize", json!({})).await.0, 401);

    let mut pi = Agent {
        url: url.clone(),
        token: pi_token.clone(),
        session: None,
    };
    pi.init().await;
    assert_eq!(
        pi.tool_names().await,
        ["fake__add", "fake__echo"],
        "denied tool hidden, sorted"
    );

    let (_, body) = pi
        .rpc(
            "tools/call",
            json!({ "name": "fake__echo", "arguments": { "b": 2, "a": 1 } }),
        )
        .await;
    assert_eq!(body["result"]["content"][0]["text"], r#"{"a": 1, "b": 2}"#);
    assert!(body["result"].get("isError").is_none());

    let (_, body) = pi
        .rpc(
            "tools/call",
            json!({ "name": "fake__wipe", "arguments": {} }),
        )
        .await;
    assert_eq!(body["result"]["isError"], true);
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("not allowed for agent pi"), "{text}");

    let (_, body) = pi
        .rpc(
            "tools/call",
            json!({ "name": "fake__eco", "arguments": {} }),
        )
        .await;
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown tool"), "{text}");

    let (_, body) = pi.rpc("resources/list", json!({})).await;
    assert_eq!(body["error"]["code"], -32601);

    // Deny by default: codex has a token but no server lists it.
    let mut codex = Agent {
        url: url.clone(),
        token: codex_token,
        session: None,
    };
    codex.init().await;
    assert!(codex.tool_names().await.is_empty());
    let (_, body) = codex
        .rpc(
            "tools/call",
            json!({ "name": "fake__echo", "arguments": {} }),
        )
        .await;
    assert_eq!(body["result"]["isError"], true);

    // A session id is bound to the agent that opened it.
    let mut thief = Agent {
        url: url.clone(),
        token: codex.token.clone(),
        session: pi.session.clone(),
    };
    assert_eq!(thief.rpc("tools/list", json!({})).await.0, 404);

    // A second pi session lists from the cache and reuses the shared process.
    let mut pi2 = Agent {
        url: url.clone(),
        token: pi_token.clone(),
        session: None,
    };
    pi2.init().await;
    assert_eq!(pi2.tool_names().await, ["fake__add", "fake__echo"]);
    let (_, body) = pi2
        .rpc(
            "tools/call",
            json!({ "name": "fake__add", "arguments": { "a": 2, "b": 3 } }),
        )
        .await;
    assert_eq!(body["result"]["content"][0]["text"], "5");
    assert_eq!(starts(&counter), 1, "one shared process for every session");

    // A missing session id is a client error.
    let mut bare = Agent {
        url: url.clone(),
        token: pi_token,
        session: None,
    };
    assert_eq!(bare.rpc("tools/list", json!({})).await.0, 400);
    std::fs::remove_dir_all(&d).unwrap();
}

#[tokio::test]
async fn tool_lists_come_from_the_cache_and_config_edits_apply_live() {
    let d = dir();
    let (script, counter, config) = (d.join("fake.py"), d.join("starts"), d.join("config.toml"));
    std::fs::write(&script, FAKE).unwrap();
    write_config(
        &config,
        &script,
        &counter,
        "[\"pi\"]",
        "per_session = true\n",
    );
    let cfg = Config {
        state_dir: d.clone(),
        ..Config::load(Some(&config)).unwrap()
    };
    let token = gw::mcp::tokens::issue(&d, "pi").unwrap();
    let url = serve(cfg).await;

    let mut a = Agent {
        url: url.clone(),
        token: token.clone(),
        session: None,
    };
    a.init().await;
    assert_eq!(a.tool_names().await.len(), 2);
    assert_eq!(
        starts(&counter),
        1,
        "no cache yet: one start to learn the tools"
    );

    // Listing again, from a fresh session, does not start anything.
    let mut b = Agent {
        url: url.clone(),
        token: token.clone(),
        session: None,
    };
    b.init().await;
    assert_eq!(b.tool_names().await.len(), 2);
    assert_eq!(starts(&counter), 1, "tools/list is served from the cache");

    // per_session: each session's first call gets its own process.
    b.rpc(
        "tools/call",
        json!({ "name": "fake__echo", "arguments": {} }),
    )
    .await;
    assert_eq!(starts(&counter), 2);

    // Revoke access in the config file; the running gateway notices without a restart.
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_config(&config, &script, &counter, "[]", "per_session = true\n");
    assert!(b.tool_names().await.is_empty(), "edit applied live");
    std::fs::remove_dir_all(&d).unwrap();
}

#[tokio::test]
async fn a_failing_server_does_not_block_calls_to_another() {
    let d = dir();
    let (script, counter, config) = (d.join("fake.py"), d.join("starts"), d.join("config.toml"));
    std::fs::write(&script, FAKE).unwrap();
    // `slow` hangs before answering initialize; `fake` is fine.
    let slow = d.join("slow.py");
    std::fs::write(&slow, "import time\ntime.sleep(30)\n").unwrap();
    write_config(
        &config,
        &script,
        &counter,
        "[\"pi\"]",
        &format!(
            "[mcp.servers.slow]\ncommand = \"python3\"\nargs = [{:?}]\nagents = [\"pi\"]\n",
            slow.display().to_string()
        ),
    );
    let cfg = Config {
        state_dir: d.clone(),
        ..Config::load(Some(&config)).unwrap()
    };
    let token = gw::mcp::tokens::issue(&d, "pi").unwrap();
    let url = serve(cfg).await;
    let mut pi = Agent {
        url,
        token,
        session: None,
    };
    pi.init().await;
    let started = std::time::Instant::now();
    let (_, body) = pi
        .rpc(
            "tools/call",
            json!({ "name": "fake__add", "arguments": { "a": 1, "b": 1 } }),
        )
        .await;
    assert_eq!(body["result"]["content"][0]["text"], "2");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the slow server was not touched"
    );
    std::fs::remove_dir_all(&d).unwrap();
}
