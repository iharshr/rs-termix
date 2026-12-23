use rs_termix_core::{NewHost, NewScript, Store};
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

struct Client {
    child: Child,
    input: ChildStdin,
    lines: tokio::io::Lines<tokio::io::BufReader<ChildStdout>>,
    id: usize,
}
impl Client {
    async fn start(db: &Path, summary_only: bool) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rs-termix"));
        cmd.arg("--db").arg(db).arg("mcp");
        if summary_only {
            cmd.arg("--summary-only");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let mut client = Self {
            child,
            input,
            lines,
            id: 0,
        };
        let response = client
            .request(
                "initialize",
                json!({
                    "protocolVersion":"2024-11-05","capabilities":{},
                    "clientInfo":{"name":"integration-test","version":"1"}
                }),
            )
            .await;
        assert!(
            response["result"]["capabilities"]["tools"].is_object(),
            "{response}"
        );
        client
            .input
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .unwrap();
        client
    }
    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params});
        self.input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(10), self.lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], self.id);
        response
    }
    async fn tools(&mut self) -> Vec<String> {
        let result = self.request("tools/list", json!({})).await;
        result["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                assert_eq!(t["annotations"]["readOnlyHint"], true);
                t["name"].as_str().unwrap().to_owned()
            })
            .collect()
    }
    async fn call(&mut self, tool: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":tool,"arguments":args}))
            .await
    }
    async fn read(&mut self, tool: &str, args: Value) -> Value {
        let reply = self.call(tool, args).await;
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("SYNTHETIC_COMMAND") && !text.contains("private-bookmark"));
        serde_json::from_str(text).unwrap()
    }
    async fn stop(mut self) {
        drop(self.input);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}

#[tokio::test]
async fn official_mcp_stdio_lifecycle() {
    let db = std::env::temp_dir().join(format!("rs-termix-mcp-{}.sqlite", uuid::Uuid::new_v4()));
    let store = Store::open(&db).await.unwrap();
    let mut client = Client::start(&db, false).await;
    assert_eq!(
        client.tools().await,
        ["list_hosts", "search_hosts", "workspace_summary"]
    );
    assert_eq!(client.read("list_hosts", json!({})).await, json!([]));
    for n in 1..=2 {
        let host = store
            .add_host(NewHost {
                name: format!("Machine {n}"),
                address: format!("server-{n}.test"),
                username: "private-user".into(),
                port: 22,
                folder: "private-group".into(),
                pinned: false,
                tags: vec![],
            })
            .await
            .unwrap();
        store
            .save_bookmark(&host, "/private-bookmark")
            .await
            .unwrap();
        store
            .save_script(
                &host,
                None,
                NewScript {
                    name: "script".into(),
                    command: "echo SYNTHETIC_COMMAND".into(),
                    directory: "".into(),
                },
            )
            .await
            .unwrap();
    }
    let first = client
        .read("search_hosts", json!({"query":"maCHine","limit":1}))
        .await;
    assert_eq!(first.as_array().unwrap().len(), 1);
    assert_eq!(first[0]["name"], "Machine 1");
    let second = client
        .read("search_hosts", json!({"query":"SERVER-2"}))
        .await;
    assert_eq!(second[0]["name"], "Machine 2");
    assert_eq!(
        client.read("search_hosts", json!({"query":"%"})).await,
        json!([])
    );
    let counts = json!({"hosts":2,"scripts":2,"bookmarks":2,"tunnels":0,"vpns":0});
    assert_eq!(client.read("workspace_summary", json!({})).await, counts);
    for (tool, args) in [
        ("list_hosts", json!({"extra":"secret"})),
        ("search_hosts", json!({"query":" "})),
        ("search_hosts", json!({"query":"test","limit":51})),
        ("search_hosts", json!({"query":"test","limit":0})),
        ("search_hosts", json!({"query":"x".repeat(129)})),
        ("search_hosts", json!({"query":"test","run":"secret"})),
        ("workspace_summary", json!({"includeHosts":true})),
        ("run_command", json!({"command":"secret"})),
    ] {
        let reply = client.call(tool, args).await;
        assert!(reply["error"].is_object(), "{reply}");
        assert!(!reply.to_string().contains("secret"));
    }
    client.stop().await;
    let mut limited = Client::start(&db, true).await;
    assert_eq!(limited.tools().await, ["workspace_summary"]);
    for tool in ["list_hosts", "search_hosts"] {
        let reply = limited.call(tool, json!({})).await;
        assert!(reply["error"].is_object());
        assert!(!reply.to_string().contains("server-"));
    }
    assert_eq!(limited.read("workspace_summary", json!({})).await, counts);
    limited.stop().await;
    drop(store);
    let _ = tokio::fs::remove_file(db).await;
}
