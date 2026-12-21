use super::*;
use crate::app::dots::OpenOrigin;
use crate::app::dots::tests::connect_fixture_dot;
use crate::app::dots::tests::install_fixture_dot;
use crate::app::test_support::make_test_app;
use pretty_assertions::assert_eq;
use tokio::io::AsyncReadExt;

#[tokio::test]
async fn only_presented_foreground_participant_messages_are_exported() -> color_eyre::Result<()> {
    let mut app = make_test_app().await;
    let (_server, client) = connect_fixture_dot(&mut app).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    install_fixture_dot(&mut app, &mut tui, client);
    let dots = &mut app.threads.dots;
    let (tx, mut rx) = watch::channel(None);
    assert!(dots.hook.output.set(Some(tx)).is_ok());
    dots.observe(None, Source::Open, &app.app_event_tx);
    dots.observe(Some("other"), Source::Open, &app.app_event_tx);
    dots.room.as_mut().unwrap().history =
        HistoryState::AwaitingPresentation(OpenOrigin::Conversation);
    dots.observe(Some("room"), Source::Open, &app.app_event_tx);
    assert!(!rx.has_changed()?);
    let room = dots.room.as_mut().unwrap();
    room.history = HistoryState::Presented;
    for (id, sender) in [
        ("1", "viewer"),
        ("local:2", "viewer"),
        ("3", "other"),
        ("4", "dot-member"),
    ] {
        room.messages.push(Arc::new(serde_json::from_value(json!({
            "id": id, "account_user_id": sender, "role":"user", "request_id":"test",
            "created_at": "2026-12-01T00:00:00Z",
            "content":{"text":"line 1\n行 2", "attachments":[
                {"type":"file","file_id":"file-1","file":{"name":"a.png","mime_type":"image/png","url":"private"}}
            ]}
        }))?));
    }
    dots.observe(Some("room"), Source::Open, &app.app_event_tx);
    let event = rx.borrow_and_update().as_ref().unwrap().event();
    assert_eq!(event["messages"].as_array().unwrap().len(), 2);
    assert_eq!(event["messages"][0]["author"], "self");
    assert_eq!(event["messages"][0]["request_id"], "test");
    assert_eq!(event["messages"][1]["request_id"], Value::Null);
    assert_eq!(event["messages"][1]["author"], "dot");
    assert_eq!(
        event["messages"][1]["files"],
        json!([{"id":"file-1","name":"a.png","mime_type":"image/png"}])
    );
    dots.observe(Some("room"), Source::State, &app.app_event_tx);
    assert!(!rx.has_changed()?);

    // A stalled reader must see the latest view, including removals.
    let (writer, mut reader) = UnixStream::pair()?;
    for _ in 0..2 {
        dots.room.as_mut().unwrap().messages.pop();
        dots.observe(Some("room"), Source::State, &app.app_event_tx);
    }
    dots.hook.output.take();
    publish(writer, rx).await?;
    let mut line = String::new();
    reader.read_to_string(&mut line).await?;
    assert_eq!(line.lines().count(), 1);
    assert!(line.ends_with('\n'));
    let latest: Value = serde_json::from_str(&line)?;
    assert_eq!(latest["messages"].as_array().unwrap().len(), 1);
    assert_eq!(latest["messages"][0]["text"], "line 1\n行 2");
    Ok(())
}

fn listen(
    dots: &mut State,
    tx_app: &crate::app_event_sender::AppEventSender,
) -> watch::Receiver<Latest> {
    let (tx, rx) = watch::channel(None);
    assert!(dots.hook.output.set(Some(tx)).is_ok());
    dots.observe(Some("room"), Source::Open, tx_app);
    rx
}

fn last(rx: &mut watch::Receiver<Latest>) -> Value {
    rx.borrow_and_update().as_ref().unwrap().event()
}

fn row(id: &str, sender: &str) -> Value {
    json!({
        "id": id, "role": "user", "account_user_id": sender,
        "created_at":"2026-01-01T00:00:01Z", "updated_at":"2026-01-01T00:00:01Z",
        "content": {"text":"same text"}
    })
}

fn add(message: &Value) -> Update {
    Update::Added(crate::dot::live::AddedMessage::from_payload(
        &json!({"message":message}),
    ))
}

fn batch(id: Uuid, updates: Vec<Update>) -> Event {
    Event::Live(
        id,
        crate::dot::live::Batch {
            updates,
            offsets: Default::default(),
        },
    )
}

#[tokio::test]
async fn push_ids_exclude_history_replay_self_and_catchup() -> color_eyre::Result<()> {
    let mut app = make_test_app().await;
    let (mut server, client) = connect_fixture_dot(&mut app).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    install_fixture_dot(&mut app, &mut tui, client);
    let id = app.threads.dots.room.as_ref().unwrap().generation;
    let mut rx = listen(&mut app.threads.dots, &app.app_event_tx);
    let a = row("a", "dot-member");
    let b = row("b", "dot-member");
    let old = row("old", "dot-member");
    let me = row("desktop", "viewer");
    let page = serde_json::from_value(json!({"items":[old]}))?;
    Box::pin(app.handle_dot(&mut tui, &mut server, Event::Older(id, Ok(page)))).await?;
    assert_eq!(last(&mut rx)["origin"]["source"], "history");
    let push = batch(id, vec![add(&old), add(&a), add(&b), add(&me)]);
    Box::pin(app.handle_dot(&mut tui, &mut server, push)).await?;
    let output = last(&mut rx);
    assert_eq!(
        output["origin"],
        json!({"source":"push","push_ids":["a","b"]})
    );
    assert_eq!(output["messages"].as_array().unwrap().len(), 4);
    Box::pin(app.handle_dot(&mut tui, &mut server, batch(id, vec![add(&a)]))).await?;
    assert!(!rx.has_changed()?);
    let catchup = batch(
        id,
        vec![
            Update::Subscribed { gap: false },
            add(&row("backfill", "dot-member")),
        ],
    );
    Box::pin(app.handle_dot(&mut tui, &mut server, catchup)).await?;
    let output = last(&mut rx);
    assert_eq!(output["origin"], json!({"source":"subscribed","gap":false}));
    assert_eq!(output["messages"].as_array().unwrap().len(), 5);

    let mut edit = a;
    edit["content"]["text"] = json!("edited");
    edit["updated_at"] = json!("2026-01-01T00:01:00Z");
    let mut removed = b;
    removed["deleted_at"] = json!("2026-01-01T00:01:00Z");
    removed["updated_at"] = removed["deleted_at"].clone();
    let snapshot = crate::dot::transport::Snapshot {
        viewer: "viewer".into(),
        dot_member: "dot-member".into(),
        viewer_read: None,
        receipt: None,
        page: serde_json::from_value(json!({"items":[edit,removed]}))?,
    };
    Box::pin(app.handle_dot(&mut tui, &mut server, Event::Refreshed(id, Ok(snapshot)))).await?;
    let output = last(&mut rx);
    assert_eq!(output["origin"]["source"], "reconcile");
    let rows = output["messages"].as_array().unwrap();
    assert!(rows.iter().any(|m| m["id"] == "a" && m["text"] == "edited"));
    assert!(!rows.iter().any(|m| m["id"] == "b"));
    Ok(())
}

async fn attach(
    dots: &mut State,
) -> std::io::Result<tokio::io::Lines<tokio::io::BufReader<UnixStream>>> {
    use tokio::io::AsyncBufReadExt;
    let (control, mut peer) = control::Control::pair(false)?;
    dots.hook.control = control;
    peer.write_all(b"{\"id\":\"i\",\"method\":\"initialize\",\"version\":2}\n")
        .await?;
    let mut lines = tokio::io::BufReader::new(peer).lines();
    assert!(lines.next_line().await?.unwrap().contains("room.current"));
    Ok(lines)
}

async fn current(
    lines: &mut tokio::io::Lines<tokio::io::BufReader<UnixStream>>,
) -> std::io::Result<Value> {
    lines
        .get_mut()
        .get_mut()
        .write_all(b"{\"id\":\"r\",\"method\":\"room.current\"}\n")
        .await?;
    let response: Value = serde_json::from_str(&lines.next_line().await?.unwrap())?;
    assert_eq!(response["id"], "r");
    Ok(response["result"]["room"].clone())
}

#[tokio::test]
async fn parked_and_stale_room_changes_never_publish_in_the_new_view() -> color_eyre::Result<()> {
    let mut app = make_test_app().await;
    let (mut server, client) = connect_fixture_dot(&mut app).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    install_fixture_dot(&mut app, &mut tui, client.clone());
    let mut peer = attach(&mut app.threads.dots).await?;
    assert!(current(&mut peer).await?.is_null());
    let mut rx = listen(&mut app.threads.dots, &app.app_event_tx);
    let first = app.threads.dots.room.as_ref().unwrap().generation;
    assert_eq!(
        current(&mut peer).await?,
        json!({"dot_id":"dot","room_id":"room","generation":first})
    );
    app.park_dot();
    assert!(current(&mut peer).await?.is_null());
    assert_eq!(last(&mut rx)["origin"]["source"], "parked");
    let old = app.threads.dots.room.take().unwrap();
    app.threads.dots.parked.insert("dot".into(), old);
    install_fixture_dot(&mut app, &mut tui, client);
    let next = app.threads.dots.room.as_mut().unwrap();
    next.profile.id = "other".into();
    next.profile.messaging_room_id = "other-room".into();
    app.chat_widget.dot_room = Some("other-room".into());
    app.threads
        .dots
        .observe(Some("other-room"), Source::Open, &app.app_event_tx);
    assert_eq!(last(&mut rx)["dot_id"], "other");
    let late = batch(first, vec![add(&row("late", "dot-member"))]);
    Box::pin(app.handle_dot(&mut tui, &mut server, late)).await?;
    assert_eq!(app.threads.dots.parked["dot"].messages.len(), 1);
    assert!(!rx.has_changed()?);
    app.threads.dots.close_room("dot");
    assert!(!rx.has_changed()?);
    assert_eq!(current(&mut peer).await?["room_id"], "other-room");
    Box::pin(app.revoke_dot_access(&mut tui, &mut server, "other")).await?;
    assert!(current(&mut peer).await?.is_null());
    let closed = last(&mut rx);
    assert_eq!(closed["origin"]["source"], "closed");
    assert!(closed.get("messages").is_none());
    Ok(())
}

#[tokio::test]
async fn disabling_or_changing_login_invalidates_the_last_view() -> color_eyre::Result<()> {
    for disable in [true, false] {
        let mut app = make_test_app().await;
        let (mut server, client) = connect_fixture_dot(&mut app).await?;
        let mut tui = crate::tui::test_support::make_test_tui()?;
        install_fixture_dot(&mut app, &mut tui, client);
        let mut peer = attach(&mut app.threads.dots).await?;
        let mut rx = listen(&mut app.threads.dots, &app.app_event_tx);
        assert!(current(&mut peer).await?.is_object());
        let id = app.threads.dots.room.as_ref().unwrap().generation;
        if disable {
            app.config
                .features
                .disable(crate::app::dots::Feature::TuiDots)?;
            app.sync_dot_availability();
            assert_ne!(app.threads.dots.room.as_ref().unwrap().generation, id);
            assert_eq!(last(&mut rx)["origin"]["source"], "disabled");
            assert!(current(&mut peer).await?.is_null());
        } else {
            Box::pin(app.handle_dot(&mut tui, &mut server, Event::IdentityChanged(id))).await?;
            assert_eq!(last(&mut rx)["origin"]["source"], "login_changed");
            assert!(app.threads.dots.hook.output.get().unwrap().is_none());
            assert!(
                tokio::time::timeout(std::time::Duration::from_secs(2), peer.next_line())
                    .await??
                    .is_none()
            );
        }
        assert!(last(&mut rx).get("messages").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn silent_reader_coalesces_and_disconnect_does_not_block_observation()
-> color_eyre::Result<()> {
    let mut app = make_test_app().await;
    let (_server, client) = connect_fixture_dot(&mut app).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    install_fixture_dot(&mut app, &mut tui, client);
    let dots = &mut app.threads.dots;
    let mut rx = listen(dots, &app.app_event_tx);
    assert_eq!(last(&mut rx)["sequence"], 1);
    let (writer, reader) = UnixStream::pair()?;
    let worker = tokio::spawn(publish(writer, rx.clone()));
    for i in 0..2000 {
        dots.room
            .as_mut()
            .unwrap()
            .messages
            .push(Arc::new(serde_json::from_value(row(
                &i.to_string(),
                "dot-member",
            ))?));
    }
    let now = std::time::Instant::now();
    dots.observe(Some("room"), Source::History, &app.app_event_tx);
    let capture = now.elapsed();
    let now = std::time::Instant::now();
    let bytes = serde_json::to_vec(&last(&mut rx))?.len() + 1;
    let encode = now.elapsed();
    tokio::task::yield_now().await;
    for i in 0..32 {
        dots.room
            .as_mut()
            .unwrap()
            .messages
            .push(Arc::new(serde_json::from_value(row(
                &format!("tail-{i}"),
                "dot-member",
            ))?));
        dots.observe(Some("room"), Source::Reconcile, &app.app_event_tx);
    }
    let newest = last(&mut rx);
    assert_eq!(newest["sequence"], 34);
    assert_eq!(newest["messages"].as_array().unwrap().len(), 2032);
    eprintln!("2000 rows capture={capture:?} encode={encode:?} bytes={bytes}");
    drop(reader);
    drop(rx);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(3), worker)
            .await??
            .is_err()
    );
    dots.observe(Some("room"), Source::State, &app.app_event_tx);
    assert!(
        dots.hook
            .output
            .get()
            .unwrap()
            .as_ref()
            .unwrap()
            .borrow()
            .is_none()
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn stalled_socket_expires_even_without_another_update() -> color_eyre::Result<()> {
    let (writer, _reader) = UnixStream::pair()?;
    writer.writable().await?;
    loop {
        match writer.try_write(&[0; 8192]) {
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e.into()),
        }
    }
    let (tx, rx) = watch::channel(None);
    tx.send_replace(Some(Arc::new(Frame {
        sequence: 1,
        generation: Uuid::new_v4(),
        source: Source::Closed,
        view: None,
    })));
    drop(tx);
    let error = publish(writer, rx).await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    Ok(())
}

#[tokio::test]
async fn dispatch_rechecks_the_view_after_an_external_send_was_queued() -> color_eyre::Result<()> {
    use crate::app_event::AppEvent;
    use crate::app_event_sender::AppEventSender;
    use std::time::Duration;
    use tokio::io::AsyncBufReadExt;
    use tokio::time::timeout;

    let mut app = make_test_app().await;
    let (mut server, client) = connect_fixture_dot(&mut app).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    install_fixture_dot(&mut app, &mut tui, client);
    let (control, peer) = control::Control::pair(true)?;
    let mut lines = tokio::io::BufReader::new(peer).lines();
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let dots = &mut app.threads.dots;
    dots.hook.control = control;
    let generation = dots.room.as_ref().unwrap().generation;
    dots.observe(Some("room"), Source::Open, &AppEventSender::new(tx));
    let send = json!({"id":"call","method":"message.send","room_id":"room","generation":generation,"text":"private"});
    lines
        .get_mut()
        .get_mut()
        .write_all(
            format!("{{\"id\":\"init\",\"method\":\"initialize\",\"version\":2}}\n{send}\n")
                .as_bytes(),
        )
        .await?;
    assert!(lines.next_line().await?.unwrap().contains("message.send"));
    let Some(AppEvent::Dot(event)) = timeout(Duration::from_secs(2), events.recv()).await? else {
        panic!("no dispatch");
    };
    assert_eq!(format!("{event:?}"), "DotHookSend");
    app.park_dot();
    Box::pin(app.handle_dot(&mut tui, &mut server, event)).await?;
    let response: Value = serde_json::from_str(&lines.next_line().await?.unwrap())?;
    assert_eq!(response, json!({"id":"call","error":"stale_room"}));
    let room = app.threads.dots.room.as_ref().unwrap();
    assert!(room.pending_sends.is_empty() && room.retries.is_empty());
    Ok(())
}

#[tokio::test]
async fn rejects_malformed_quotes_and_attachments_before_dispatch() -> color_eyre::Result<()> {
    use tokio::io::AsyncBufReadExt;
    let (_control, mut peer) = control::Control::pair(true)?;
    peer.write_all(b"{\"id\":\"init\",\"method\":\"initialize\",\"version\":2}\n")
        .await?;
    let mut lines = tokio::io::BufReader::new(peer).lines();
    assert!(
        lines
            .next_line()
            .await?
            .unwrap()
            .contains("message.send.reply_to")
    );
    for (field, value) in [
        ("text", json!(" \n")),
        ("reply_to", Value::Null),
        ("reply_to", json!(" ")),
        ("reply_to", json!(7)),
        ("reply_to", json!({"message_id":"m"})),
        ("attachments", json!(["file"])),
        ("images", json!([])),
        (
            "images",
            json!(vec!["a"; crate::dot::transport::MAX_IMAGES + 1]),
        ),
        ("images", json!(["a", ""])),
        ("images", json!(["a", 1])),
        ("images", json!("picture")),
        ("files", json!(["file"])),
    ] {
        let mut req = json!({"id":"q","method":"message.send","room_id":"room","generation":Uuid::new_v4(),"text":"hi"});
        req[field] = value;
        lines
            .get_mut()
            .get_mut()
            .write_all(format!("{req}\n").as_bytes())
            .await?;
        let result: Value = serde_json::from_str(&lines.next_line().await?.unwrap())?;
        assert_eq!(result, json!({"id":"q","error":"invalid_params"}));
    }
    Ok(())
}

#[tokio::test]
async fn each_dispatch_returns_only_its_own_queue_id() -> color_eyre::Result<()> {
    let mut app = make_test_app().await;
    let (mut server, client) = connect_fixture_dot(&mut app).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    install_fixture_dot(&mut app, &mut tui, client);
    let (control, _peer) = control::Control::pair(true)?;
    let dots = &mut app.threads.dots;
    dots.hook.control = control;
    let room = dots.room.as_mut().unwrap();
    let generation = room.generation;
    room.messages.push(Arc::new(serde_json::from_value(row(
        "parent",
        "dot-member",
    ))?));
    let mut thread = crate::app::dots::reply_history::ReplyThreadHistory::new("parent".into());
    let mut child = row("child", "dot-member");
    child["reply_root_message_id"] = json!("parent");
    thread
        .replies
        .insert("child".into(), Arc::new(serde_json::from_value(child)?));
    room.reply_histories.push(thread);
    dots.observe(Some("room"), Source::Open, &app.app_event_tx);
    for target in [None, Some("parent"), Some("child"), Some("missing")] {
        let (accepted, queued) = tokio::sync::oneshot::channel();
        let event = Event::HookSend(crate::dot::HookSend {
            room: "room".into(),
            generation,
            draft: Box::new("identical".into()),
            reply_to: target.map(String::from),
            accepted,
        });
        Box::pin(app.handle_dot(&mut tui, &mut server, event)).await?;
        let room = app.threads.dots.room.as_ref().unwrap();
        if target == Some("missing") {
            assert_eq!(queued.await?, Err("reply_unavailable"));
            assert!(room.retries.is_empty() && app.chat_widget.composer_is_empty());
        } else {
            let pending = room.pending_sends.last().unwrap();
            assert_eq!(queued.await?, Ok(pending.attempt));
            assert_eq!(
                pending
                    .message
                    .reply_to
                    .as_ref()
                    .map(|r| r.message_id.as_str()),
                target
            );
        }
    }
    let sends = &app.threads.dots.room.as_ref().unwrap().pending_sends;
    assert_eq!(sends.len(), 3);
    assert_eq!(
        sends[2].message.reply_root_message_id.as_deref(),
        Some("parent")
    );
    assert_ne!(sends[0].attempt, sends[1].attempt);
    Ok(())
}

#[tokio::test]
async fn image_send_returns_the_publication_id_and_preserves_the_caption() -> color_eyre::Result<()>
{
    let mut app = make_test_app().await;
    let (mut server, client) = connect_fixture_dot(&mut app).await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    install_fixture_dot(&mut app, &mut tui, client);
    let (control, _peer) = control::Control::pair(true)?;
    let dots = &mut app.threads.dots;
    dots.hook.control = control;
    let generation = dots.room.as_ref().unwrap().generation;
    dots.observe(Some("room"), Source::Open, &app.app_event_tx);
    let text = "  [Image #1]\n原文  ";
    let draft = crate::chatwidget::create_initial_user_message(
        Some(text.into()),
        vec!["single.png".into()],
        vec![],
    )
    .unwrap();
    let (accepted, queued) = tokio::sync::oneshot::channel();
    let event = Event::HookSend(crate::dot::HookSend {
        room: "room".into(),
        generation,
        draft: Box::new(draft),
        reply_to: None,
        accepted,
    });
    Box::pin(app.handle_dot(&mut tui, &mut server, event)).await?;
    let pending = &app.threads.dots.room.as_ref().unwrap().pending_sends[0];
    assert_eq!(queued.await?, Ok(pending.retry.request));
    assert_ne!(pending.attempt, pending.retry.request);
    assert_eq!(pending.message.content.text.as_deref(), Some(text));
    assert_eq!(pending.message.content.attachments.len(), 1);
    Ok(())
}
