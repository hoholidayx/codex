use anyhow::Context;
use anyhow::Result;
use codex_utils_cargo_bin::cargo_bin;
use codex_utils_cargo_bin::find_resource;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::process::Command;
use tokio::time::timeout;

// Read each reply before closing stdin, so buffering until EOF fails the test.
async fn exchange(input: &[u8], count: usize) -> Result<Vec<Value>> {
    let home = tempfile::tempdir()?;
    let mut child = Command::new(cargo_bin("dot-native")?)
        .env_clear()
        .env("CODEX_HOME", home.path())
        .current_dir(home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().context("missing stdin")?;
    let mut lines = BufReader::new(child.stdout.take().context("missing stdout")?).lines();
    stdin.write_all(input).await?;
    let mut replies = Vec::new();
    for _ in 0..count {
        let line = timeout(Duration::from_secs(5), lines.next_line())
            .await??
            .context("missing response")?;
        replies.push(serde_json::from_str(&line)?);
    }
    drop(stdin);
    let output = timeout(Duration::from_secs(5), child.wait_with_output()).await??;
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(lines.next_line().await?, None);
    assert!(home.path().read_dir()?.next().is_none());
    Ok(replies)
}

#[tokio::test]
async fn offline_handshake_and_unsupported_send() -> Result<()> {
    let input = std::fs::read(find_resource!("tests/fixtures/dot-native/n1a.jsonl")?)?;
    let replies = exchange(&input, 2).await?;
    assert_eq!(
        replies,
        vec![
            json!({"jsonrpc":"2.0","id":1,"result":{
                "protocol_version":1,"mode":"offline","capabilities":[]
            }}),
            json!({"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"Method not found"}}),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn bad_frames_are_isolated_and_notifications_are_silent() -> Result<()> {
    let input = br#"{broken
{"id":1,"method":"initialize"}
{"jsonrpc":"2.0","id":false,"method":"initialize"}
{"jsonrpc":"2.0","method":"notify"}
{"jsonrpc":"2.0","id":"unknown","method":"unknown"}
{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocol_version":2}}
{"jsonrpc":"2.0","id":4,"method":"initialize","params":{}}
{"jsonrpc":"2.0","id":"ok","method":"initialize","params":{"protocol_version":1}}
"#;
    let replies = exchange(input, 7).await?;
    for (reply, (id, code)) in replies.iter().zip([
        (Value::Null, -32700),
        (Value::Null, -32600),
        (Value::Null, -32600),
        (json!("unknown"), -32601),
        (json!(3), -32602),
        (json!(4), -32602),
    ]) {
        assert_eq!(reply.get("id"), Some(&id));
        assert_eq!(reply["error"]["code"], code);
    }
    assert_eq!(replies[6]["id"], "ok");
    assert_eq!(replies[6]["result"]["protocol_version"], 1);
    Ok(())
}
