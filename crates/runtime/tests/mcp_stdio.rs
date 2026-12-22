use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
#[tokio::test]
async fn official_mcp_stdio_lifecycle() {
    let db = std::env::temp_dir().join(format!("rs-termix-mcp-{}.sqlite", uuid::Uuid::new_v4()));
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_rs-termix"))
        .arg("--db")
        .arg(&db)
        .arg("mcp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    for (request, id) in [
        (
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"integration-test","version":"1"}}}),
            1,
        ),
        (json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}), 2),
        (
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_hosts","arguments":{}}}),
            3,
        ),
    ] {
        input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(std::time::Duration::from_secs(10), output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], id);
        assert!(response.get("error").is_none(), "{response}");
        if id == 1 {
            input
                .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
                .await
                .unwrap();
        }
        if id == 2 {
            assert_eq!(response["result"]["tools"][0]["name"], "list_hosts");
        }
        if id == 3 {
            assert_eq!(response["result"]["content"][0]["text"], "[]");
        }
    }
    drop(input);
    tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    let _ = tokio::fs::remove_file(db).await;
}
