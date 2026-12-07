use gw::acp::transport::Transport;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test]
async fn initialize_denies_permission_and_filesystem_without_execution() {
    let (client, agent) = tokio::io::duplex(4096);
    let (read, write) = tokio::io::split(client);
    let transport = Transport::connect(BufReader::new(read), write);
    let task = tokio::spawn(async move {
        let (read, mut write) = tokio::io::split(agent);
        let mut lines = BufReader::new(read).lines();
        let request: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":\"permission\",\"method\":\"session/request_permission\",\"params\":{}}\n").await.unwrap();
        let permission: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(permission["result"]["outcome"]["outcome"], "cancelled");
        write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"fs/write_text_file\",\"params\":{}}\n",
            )
            .await
            .unwrap();
        let denied: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(denied["error"]["code"], -32601);
        let response = json!({"jsonrpc":"2.0","id":request["id"],"result":{"protocolVersion":1}});
        write
            .write_all(format!("{response}\n").as_bytes())
            .await
            .unwrap();
    });
    assert_eq!(
        transport
            .request(
                "initialize",
                json!({"protocolVersion":1,"clientCapabilities":{}}),
                Duration::from_secs(2)
            )
            .await
            .unwrap()["protocolVersion"],
        1
    );
    task.await.unwrap();
}

#[tokio::test]
async fn oversized_and_malformed_frames_fail_without_payload_leak() {
    for payload in [
        vec![b'x'; 1024 * 1024 + 1],
        b"secret malformed payload\n".to_vec(),
    ] {
        let (client, mut agent) = tokio::io::duplex(4096);
        let (read, write) = tokio::io::split(client);
        let transport = Transport::connect(BufReader::new(read), write);
        let task = tokio::spawn(async move {
            let _ = agent.write_all(&payload).await;
        });
        let error = transport
            .request("initialize", json!({}), Duration::from_secs(2))
            .await
            .unwrap_err();
        assert!(!format!("{error:#}").contains("secret"));
        drop(transport);
        task.await.unwrap();
    }
}

#[tokio::test]
async fn timeout_does_not_replay_request() {
    let (client, agent) = tokio::io::duplex(4096);
    let (read, write) = tokio::io::split(client);
    let transport = Transport::connect(BufReader::new(read), write);
    assert!(transport
        .request("session/prompt", json!({}), Duration::from_millis(20))
        .await
        .is_err());
    let mut lines = BufReader::new(agent).lines();
    assert!(lines
        .next_line()
        .await
        .unwrap()
        .unwrap()
        .contains("session/prompt"));
    assert!(
        tokio::time::timeout(Duration::from_millis(20), lines.next_line())
            .await
            .is_err()
    );
}
