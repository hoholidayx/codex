//! Drive an actual stdio process. Hold HTTP history until the socket has sent its early adds.
use anyhow::Context;
use anyhow::Result;
use app_test_support::ChatGptAuthFixture;
use app_test_support::write_chatgpt_auth;
use axum::extract::ws::Message;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::Method;
use axum::http::Uri;
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use codex_login::AuthCredentialsStoreMode;
use codex_utils_cargo_bin::cargo_bin;
use codex_utils_cargo_bin::find_resource;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::time::timeout;
use tokio_util::task::AbortOnDropHandle;

const TOPIC: &str = "calpico-chatgpt-messaging";

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Primary,
    Shared,
    DelayedAdd,
    Disconnect,
}

struct Fixture {
    scenario: Scenario,
    data: Value,
    socket: String,
    requests: Mutex<Vec<(Method, Uri)>>,
    reading: Notify,
    release: Notify,
}

impl Fixture {
    fn rows(&self, key: &str) -> Vec<&Value> {
        self.data[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| &self.data["messages"][id.as_str().unwrap()])
            .collect()
    }

    fn adds(&self, key: &str) -> Message {
        let frames: Vec<_> = self
            .rows(key)
            .into_iter()
            .map(|row| {
                json!({
                    "topic_id":TOPIC, "payload":{"type":"calpico-message-add",
                        "payload":{"room_id":self.data["room_id"], "message":row}}
                })
            })
            .collect();
        Message::from(json!(frames).to_string())
    }

    async fn http(&self, method: Method, uri: Uri) -> String {
        self.requests.lock().unwrap().push((method, uri.clone()));
        let room = self.data["room_id"].as_str().unwrap();
        let response = match uri.path() {
            "/api/codex/accounts/check" | "/wham/accounts/check" => json!({"accounts":[{
                "id":"account","structure":"personal","workspace_backend_origin":"https://chatgpt.com",
                "account_routing_override":"NO_CONSTRAINT"}]}),
            "/tbo/primary" if self.scenario != Scenario::Shared => {
                json!({"profile":{"id":"dot","display_name":"Primary","messaging_room_id":room}})
            }
            "/tbo/dot" if self.scenario == Scenario::Shared => {
                json!({"id":"dot","display_name":"Shared","scope":"shared"})
            }
            "/messaging/dots/dot/dm" if self.scenario == Scenario::Shared => json!({"id":room}),
            "/celsius/ws/user" => json!({"websocket_url":self.socket}),
            p if p == format!("/messaging/rooms/{room}") => json!({
                "id":room,"aeon_id":"dot","membership_status":"active",
                "members":[{"account_user_id":"viewer"},{"aeon_id":"dot","account_user_id":"member"}]
            }),
            p if p == format!("/messaging/rooms/{room}/messages") => {
                if uri.query().unwrap_or_default().contains("before=older") {
                    if self.scenario == Scenario::Disconnect {
                        self.reading.notify_one();
                        self.release.notified().await;
                    }
                    json!({"items":self.rows("history")})
                } else {
                    let mut rows = self.rows("initial");
                    if self.scenario == Scenario::DelayedAdd
                        && self
                            .requests
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|(_, req)| req.path() == p)
                            .count()
                            >= 3
                    {
                        rows.push(&self.data["messages"]["m3"]);
                    } else {
                        self.reading.notify_one();
                        self.release.notified().await;
                    }
                    json!({"items":rows,"prev_cursor":"older"})
                }
            }
            _ => Value::Null,
        };
        response.to_string()
    }

    fn verify_requests(&self, expected_pages: usize) {
        let mut pages = 0;
        let mut dms = 0;
        let mut sockets = 0;
        for (method, uri) in self.requests.lock().unwrap().iter() {
            if uri.path() == "/messaging/dots/dot/dm" {
                assert_eq!(*method, Method::POST);
                dms += 1;
                continue;
            }
            assert_eq!(*method, Method::GET);
            if uri.path() == "/celsius/ws/user" {
                sockets += 1;
            }
            let room = self.data["room_id"].as_str().unwrap();
            if uri.path() == format!("/messaging/rooms/{room}/messages") {
                pages += 1;
            } else {
                assert!(
                    matches!(
                        uri.path(),
                        "/api/codex/accounts/check"
                            | "/wham/accounts/check"
                            | "/tbo/primary"
                            | "/tbo/dot"
                            | "/celsius/ws/user"
                    ) || uri.path() == format!("/messaging/rooms/{room}"),
                    "unexpected request {uri}"
                );
            }
        }
        assert_eq!(dms, usize::from(self.scenario == Scenario::Shared));
        assert_eq!(sockets, 1);
        assert_eq!(pages, expected_pages);
    }
}

fn ids(result: &Value) -> Vec<&str> {
    result["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect()
}

async fn replay(scenario: Scenario) -> Result<()> {
    let home = tempfile::tempdir()?;
    let http = TcpListener::bind("127.0.0.1:0").await?;
    let (upgraded, mut socket) = tokio::sync::mpsc::channel(1);
    let fixture = Arc::new(Fixture {
        data: serde_json::from_slice(&std::fs::read(find_resource!(
            "tests/fixtures/dot-native/n2a.json"
        )?)?)?,
        socket: format!("ws://{}/socket", http.local_addr()?),
        scenario,
        requests: Mutex::default(),
        reading: Notify::new(),
        release: Notify::new(),
    });
    let handler = Arc::clone(&fixture);
    let router = axum::Router::new()
        .route(
            "/socket",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |socket| async move {
                    let _ = upgraded.send(socket).await;
                })
            }),
        )
        .fallback(move |method: Method, uri: Uri| async move { handler.http(method, uri).await });
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "chatgpt_base_url = \"http://{}\"\ncli_auth_credentials_store = \"file\"\n",
            http.local_addr()?
        ),
    )?;
    let _server =
        AbortOnDropHandle::new(tokio::spawn(async move { axum::serve(http, router).await }));
    let claims = json!({"https://api.openai.com/auth":{"chatgpt_account_id":"account","chatgpt_user_id":"viewer"}});
    let token = URL_SAFE_NO_PAD.encode(claims.to_string());
    write_chatgpt_auth(
        home.path(),
        ChatGptAuthFixture::new(format!("e30.{token}.signature"))
            .account_id("account")
            .chatgpt_account_id("account")
            .chatgpt_user_id("viewer"),
        AuthCredentialsStoreMode::File,
    )?;
    let mut child = Command::new(cargo_bin("dot-native")?)
        .arg("--read-only")
        .env_clear()
        .env("HOME", home.path())
        .env("CODEX_HOME", home.path())
        .current_dir(home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    macro_rules! send {
        ($id:expr, $method:expr, $params:expr) => {{
            let request=json!({"jsonrpc":"2.0","id":$id,"method":$method,"params":$params});
            input.write_all(format!("{request}\n").as_bytes()).await?;
        }};
    }
    macro_rules! read {
        () => {
            serde_json::from_str::<Value>(&lines.next_line().await?.context("missing frame")?)?
        };
    }
    send!(1, "initialize", json!({"protocol_version":1}));
    assert_eq!(read!()["result"]["mode"], "read_only");
    send!(2, "dot/open", json!({"primary":true,"dot_id":"dot"}));
    assert_eq!(read!()["error"]["code"], -32602);
    assert!(fixture.requests.lock().unwrap().is_empty());
    let target = if scenario == Scenario::Shared {
        json!({"dot_id":"dot"})
    } else {
        json!({"primary":true})
    };
    send!(3, "dot/open", target);
    let mut ws = tokio::select! {
        accepted = socket.recv() => accepted.context("socket not upgraded")?,
        line = lines.next_line() => anyhow::bail!("open ended before subscription: {:?}, {:?}",line?,fixture.requests.lock().unwrap()),
    };
    let commands: Value = serde_json::from_str(ws.recv().await.unwrap()?.to_text()?)?;
    assert_eq!(commands.as_array().unwrap().len(), 2);
    assert_eq!(commands[1]["command"]["topic_id"], TOPIC);
    ws.send(Message::from(
        json!([{"id":2,"reply":{"topic_id":TOPIC}}]).to_string(),
    ))
    .await?;
    tokio::select! {
        _ = fixture.reading.notified() => {}
        line = lines.next_line() => anyhow::bail!("open ended before history: {:?}, {:?}",line?,fixture.requests.lock().unwrap()),
    }
    if scenario == Scenario::DelayedAdd {
        let mut partial = fixture.data["messages"]["m3"].clone();
        partial.as_object_mut().unwrap().remove("updated_at");
        ws.send(Message::from(
            json!([{"topic_id":TOPIC,"payload":{"type":"calpico-message-add",
            "payload":{"room_id":fixture.data["room_id"],"message":partial}}}])
            .to_string(),
        ))
        .await?;
    } else {
        ws.send(fixture.adds("during")).await?;
    }
    fixture.release.notify_one();
    let initial = read!();
    let first = &initial["result"];
    assert_eq!(first["source"], "initial");
    assert_eq!(ids(first), ["m1", "m2"]);
    assert_eq!(first["messages"][0]["sender"], "self");
    assert_eq!(first["has_more"], true);
    let view = json!({"view_id":first["view_id"]});
    if scenario == Scenario::DelayedAdd {
        fixture.reading.notified().await;
        fixture.release.notify_one();
        // No second push. Only the next HTTP read contains the announced message.
        let line = timeout(Duration::from_secs(9), lines.next_line()).await??;
        let recovered: Value = serde_json::from_str(&line.context("missing recovery")?)?;
        assert_eq!(recovered["method"], "dot/snapshot");
        assert_eq!(recovered["params"]["source"], "recovery");
        assert_eq!(recovered["params"]["revision"], 2);
        assert_eq!(recovered["params"]["view_id"], first["view_id"]);
        assert_eq!(ids(&recovered["params"]), ["m1", "m2", "m3"]);
        send!(4, "dot/snapshot", view);
        assert_eq!(ids(&read!()["result"]), ["m1", "m2", "m3"]);
        // A resolved announcement must not keep polling an idle room.
        tokio::select! {
            _ = fixture.reading.notified() => anyhow::bail!("unexpected read"),
            frame = lines.next_line() => anyhow::bail!("unexpected frame {:?}",frame?),
            _ = tokio::time::sleep(Duration::from_secs(6)) => {}
        }
        send!(5, "dot/close", view);
        assert_eq!(read!()["result"]["closed"], true);
        drop(input);
        assert!(child.wait().await?.success());
        fixture.verify_requests(3);
        return Ok(());
    }
    let live = read!();
    assert_eq!(live["method"], "dot/message");
    let event = &live["params"];
    assert_eq!(event["view_id"], first["view_id"]);
    assert_eq!(event["revision"], 2);
    assert_eq!(event["message"]["id"], "m3");
    assert_eq!(event["message"]["sender"], "dot");
    assert_eq!(event["message"]["reply_to_id"], "m1");
    assert_eq!(event["message"]["attachments"][0]["file_id"], "img");
    ws.send(fixture.adds("replay")).await?;
    send!(4, "dot/snapshot", view);
    let current = read!();
    assert_eq!(ids(&current["result"]), ["m1", "m2", "m3"]);
    assert_eq!(current["result"]["revision"], 2);
    fixture.verify_requests(1);
    send!(5, "dot/history", json!({"view_id":"expired"}));
    assert_eq!(read!()["error"]["code"], -32021);
    send!(6, "dot/history", view);
    if scenario == Scenario::Disconnect {
        fixture.reading.notified().await;
        ws.send(Message::Close(None)).await?;
        // Stall stdin handling beyond the TUI reconnect interval.
        assert!(
            timeout(Duration::from_secs(6), socket.recv())
                .await
                .is_err()
        );
        fixture.release.notify_one();
        assert_eq!(read!()["result"]["source"], "history");
        let closed = read!();
        assert_eq!(closed["method"], "dot/close");
        assert_eq!(closed["params"]["view_id"], first["view_id"]);
        assert_eq!(closed["params"]["error"]["code"], -32023);
        send!(7, "dot/snapshot", view);
        assert_eq!(read!()["error"]["code"], -32021);
        drop(input);
        assert!(child.wait().await?.success());
        fixture.verify_requests(2);
        return Ok(());
    }
    let older = read!();
    assert_eq!(older["result"]["source"], "history");
    assert_eq!(ids(&older["result"]), ["m0", "m1", "m2", "m3"]);
    assert_eq!(older["result"]["has_more"], false);
    send!(7, "dot/history", view);
    assert_eq!(read!()["result"]["revision"], 3);
    send!(8, "dot/send", view);
    assert_eq!(read!()["error"]["code"], -32601);
    send!(9, "dot/close", view);
    assert_eq!(read!()["result"]["closed"], true);
    let _ = ws.send(fixture.adds("late")).await;
    send!(10, "dot/snapshot", view);
    assert_eq!(read!()["error"]["code"], -32021);
    assert!(!matches!(ws.recv().await, Some(Ok(Message::Text(_)))));
    drop(input);
    let output = child.wait_with_output().await?;
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(lines.next_line().await?, None);
    fixture.verify_requests(2);
    Ok(())
}

#[tokio::test]
async fn primary_room_replay() -> Result<()> {
    timeout(Duration::from_secs(30), replay(Scenario::Primary)).await?
}

#[tokio::test]
async fn shared_room_replay() -> Result<()> {
    timeout(Duration::from_secs(30), replay(Scenario::Shared)).await?
}

#[tokio::test]
async fn delayed_add_recovers_without_another_push() -> Result<()> {
    timeout(Duration::from_secs(30), replay(Scenario::DelayedAdd)).await?
}

#[tokio::test]
async fn disconnect_during_history_does_not_reconnect() -> Result<()> {
    timeout(Duration::from_secs(30), replay(Scenario::Disconnect)).await?
}
