use anyhow::Context;
use anyhow::Result;
use app_test_support::ChatGptAuthFixture;
use app_test_support::write_chatgpt_auth;
use codex_login::AuthCredentialsStoreMode;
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
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;
use wiremock::matchers::query_param;
use wiremock::matchers::query_param_is_missing;

// Read each reply before closing stdin, so buffering until EOF fails the test.
async fn exchange(input: &[u8], count: usize) -> Result<Vec<Value>> {
    let home = tempfile::tempdir()?;
    let output = run(&home, &[], input, count).await?;
    assert!(home.path().read_dir()?.next().is_none());
    Ok(output)
}

async fn run(
    home: &tempfile::TempDir,
    args: &[&str],
    input: &[u8],
    count: usize,
) -> Result<Vec<Value>> {
    let mut child = Command::new(cargo_bin("dot-native")?)
        .args(args)
        .env_clear()
        .env("HOME", home.path())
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
        let line = timeout(Duration::from_secs(15), lines.next_line())
            .await??
            .context("missing response")?;
        replies.push(serde_json::from_str(&line)?);
    }
    drop(stdin);
    let output = timeout(Duration::from_secs(5), child.wait_with_output()).await??;
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(lines.next_line().await?, None);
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

#[tokio::test]
async fn directory_stays_idle_until_a_negotiated_request() -> Result<()> {
    let home = tempfile::tempdir()?;
    let input = br#"{"jsonrpc":"2.0","id":0,"method":"dot/list"}
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":2}}
{"jsonrpc":"2.0","id":2,"method":"dot/list"}
{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocol_version":1}}
{"jsonrpc":"2.0","method":"dot/list"}
{"jsonrpc":"2.0","id":4,"method":"dot/open"}
"#;
    let replies = run(&home, &["--directory"], input, 5).await?;
    assert_eq!(replies[0]["error"]["code"], -32002);
    assert_eq!(replies[1]["error"]["code"], -32602);
    assert_eq!(replies[2]["error"]["code"], -32002);
    assert_eq!(replies[3]["result"]["capabilities"], json!(["dot/list"]));
    assert_eq!(replies[4]["error"]["code"], -32601);
    assert!(home.path().read_dir()?.next().is_none());
    Ok(())
}

#[tokio::test]
async fn failed_renegotiation_preserves_the_negotiated_version() -> Result<()> {
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join("config.toml"),
        "cli_auth_credentials_store = \"file\"\n",
    )?;
    let input = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1}}
{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocol_version":2}}
{"jsonrpc":"2.0","id":3,"method":"dot/list"}
"#;
    let replies = run(&home, &["--directory"], input, 3).await?;
    assert_eq!(replies[0]["result"]["protocol_version"], 1);
    assert_eq!(replies[1]["error"]["code"], -32602);
    assert_eq!(replies[2]["error"]["code"], -32011);
    Ok(())
}

async fn request_directory(http: &MockServer, signed_in: bool) -> Result<Value> {
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "chatgpt_base_url = {:?}\ncli_auth_credentials_store = \"file\"\n",
            http.uri()
        ),
    )?;
    if signed_in {
        write_chatgpt_auth(
            home.path(),
            ChatGptAuthFixture::new("fixture-token")
                .account_id("account")
                .chatgpt_account_id("account")
                .chatgpt_user_id("viewer"),
            AuthCredentialsStoreMode::File,
        )?;
    }
    Mock::given(method("GET"))
        .and(path("/api/codex/accounts/check"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "accounts":[{"id":"account","structure":"personal",
                "workspace_backend_origin":"https://chatgpt.com","account_routing_override":"NO_CONSTRAINT"}]
        })))
        .mount(http).await;
    let input = std::fs::read(find_resource!("tests/fixtures/dot-native/n1b.jsonl")?)?;
    let mut replies = run(&home, &["--directory"], &input, 2).await?;
    assert_eq!(
        replies[0]["result"],
        json!({"protocol_version":1,"mode":"directory","capabilities":["dot/list"]})
    );
    assert_eq!(replies[1]["id"], "list");
    for request in http.received_requests().await.unwrap() {
        assert_eq!(request.method.as_str(), "GET");
        assert!(
            matches!(request.url.path(), "/api/codex/accounts/check" | "/tbo"),
            "Unexpected path {}",
            request.url.path()
        );
    }
    Ok(replies.remove(1))
}

#[tokio::test]
async fn directory_combines_pages_without_opening_rooms() -> Result<()> {
    let http = MockServer::start().await;
    Mock::given(path("/tbo"))
        .and(query_param_is_missing("cursor"))
        .and(query_param("include_room_preview", "false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items":[{"id":"one","display_name":"Primary","is_primary":true,
                "messaging_room_id":"00000000-0000-4000-b000-000000000001"}],"cursor":"next"
        })))
        .expect(1)
        .mount(&http)
        .await;
    Mock::given(path("/tbo"))
        .and(query_param("cursor", "next"))
        .and(query_param("include_room_preview", "false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items":[{"id":"two","display_name":"Shared","scope":"shared","is_primary":false}]
        })))
        .expect(1)
        .mount(&http)
        .await;
    let reply = request_directory(&http, true).await?;
    assert_eq!(
        reply["result"],
        json!({"items":[
            {"dot_id":"one","display_name":"Primary","is_primary":true,"is_shared":false},
            {"dot_id":"two","display_name":"Shared","is_primary":false,"is_shared":true}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn directory_reports_missing_login_without_requests() -> Result<()> {
    let http = MockServer::start().await;
    let reply = request_directory(&http, false).await?;
    assert_eq!(reply["error"]["code"], -32011);
    assert!(http.received_requests().await.unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn directory_rejects_expired_login_without_exposing_response_body() -> Result<()> {
    let http = MockServer::start().await;
    Mock::given(path("/tbo"))
        .respond_with(ResponseTemplate::new(401).set_body_string("fixture-private"))
        .expect(1)
        .mount(&http)
        .await;
    let reply = request_directory(&http, true).await?;
    assert_eq!(
        reply["error"],
        json!({"code":-32013,"message":"Login expired"})
    );
    Ok(())
}
