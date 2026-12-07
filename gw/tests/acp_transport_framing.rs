use gw::acp::transport::Transport;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test]
async fn partial_frame_survives_concurrent_request_and_out_of_order_responses() {
    let (client, agent) = tokio::io::duplex(4096);
    let (read, write) = tokio::io::split(client);
    let transport = Arc::new(Transport::connect(BufReader::new(read), write));
    let (partial_sent, partial_ready) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let (read, mut write) = tokio::io::split(agent);
        let mut lines = BufReader::new(read).lines();
        let a: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",")
            .await
            .unwrap();
        partial_sent.send(()).unwrap();
        let b: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        write
            .write_all(b"\"params\":{\"sessionId\":\"test\"}}\n")
            .await
            .unwrap();
        for message in [b, a] {
            let response = json!({"jsonrpc":"2.0","id":message["id"],"result":message["method"]});
            write
                .write_all(format!("{response}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let first = transport.clone();
    let a = tokio::spawn(async move {
        first
            .request("first", json!({}), Duration::from_secs(2))
            .await
            .unwrap()
    });
    partial_ready.await.unwrap();
    assert_eq!(
        transport
            .request("second", json!({}), Duration::from_secs(2))
            .await
            .unwrap(),
        "second"
    );
    assert_eq!(a.await.unwrap(), "first");
    task.await.unwrap();
    let mut transport = Arc::try_unwrap(transport).ok().unwrap();
    assert_eq!(transport.next_update().await.unwrap()["sessionId"], "test");
}
