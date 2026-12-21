//! Opt-in observer of the foreground room after the TUI has applied a Dot event.
//! Only the latest view matters. Never wait for a reader on the UI task.
use super::HistoryState;
use super::State;
use crate::dot::transport::Attachment;
use crate::dot::transport::Message;
use serde_json::Value;
use serde_json::json;
use std::cell::OnceCell;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::sync::watch;
use uuid::Uuid;

type Latest = Option<Arc<View>>;

#[derive(Default)]
pub(super) struct Hook(OnceCell<Option<watch::Sender<Latest>>>);

#[derive(PartialEq)]
struct View {
    generation: Uuid,
    dot_id: String,
    room_id: String,
    viewer: String,
    messages: Vec<Arc<Message>>,
    typing: Option<crate::dot::typing::Label>,
    activity: Option<&'static str>,
    viewer_read: Option<chrono::DateTime<chrono::Utc>>,
    dot_read: Option<chrono::DateTime<chrono::Utc>>,
}

impl State {
    pub(super) fn observe(&self, active: Option<&str>) {
        let Some(room) = &self.room else { return };
        if room.history != HistoryState::Presented
            || active != Some(room.profile.messaging_room_id.as_str())
        {
            return;
        }
        let Some(tx) = self.hook.0.get_or_init(start) else {
            return;
        };
        if tx.is_closed() {
            return;
        }
        let view = View {
            generation: room.generation,
            dot_id: room.profile.id.clone(),
            room_id: room.profile.messaging_room_id.clone(),
            viewer: room.viewer.clone(),
            messages: room
                .messages
                .iter()
                .filter(|m| room.is_visible(m))
                .cloned()
                .collect(),
            typing: room.sync.typing.label().cloned(),
            activity: room.sync.activity.map(|a| a.label()),
            viewer_read: room.sync.viewer_read,
            dot_read: room.sync.read.as_ref().map(|r| r.last_read_at),
        };
        tx.send_if_modified(|last| {
            if last.as_deref() == Some(&view) {
                return false;
            }
            *last = Some(Arc::new(view));
            true
        });
    }
}

fn start() -> Option<watch::Sender<Latest>> {
    let path = PathBuf::from(std::env::var_os("CODEX_DOT_HOOK_SOCKET")?);
    if !path.is_absolute() {
        return None;
    }
    let (tx, rx) = watch::channel(None);
    tokio::spawn(async move {
        if let Ok(stream) = UnixStream::connect(path).await {
            let _ = publish(stream, rx).await;
        }
    });
    Some(tx)
}

async fn publish(mut stream: UnixStream, mut rx: watch::Receiver<Latest>) -> std::io::Result<()> {
    while rx.changed().await.is_ok() {
        let mut line = {
            let Some(view) = rx.borrow_and_update().clone() else {
                continue;
            };
            serde_json::to_vec(&view.event())?
        };
        line.push(b'\n');
        stream.write_all(&line).await?;
    }
    Ok(())
}

impl View {
    fn event(&self) -> Value {
        let messages: Vec<_> = self.messages.iter().map(|m| {
            let files: Vec<_> = m.content.attachments.iter().filter_map(|a| {
                let Attachment::File {file_id, file, ..} = a else { return None };
                Some(json!({
                    "id": file_id,
                    "name": file.as_ref().and_then(|f| f.name.as_deref()),
                    "mime_type": file.as_ref().and_then(|f| f.mime_type.as_deref()),
                }))
            }).collect();
            json!({
                "id": m.id,
                "author": if m.account_user_id.as_deref() == Some(&self.viewer) { "self" } else { "dot" },
                "created_at": m.created_at,
                "updated_at": m.updated_at,
                "text": m.content.text,
                "reply_to": m.reply_to.as_ref().map(|r| &r.message_id),
                "reply_root": m.reply_root_message_id,
                "files": files,
            })
        }).collect();
        json!({
            "version": 1,
            "event": "dot.snapshot",
            "dot_id": self.dot_id,
            "room_id": self.room_id,
            "generation": self.generation,
            "activity": self.activity,
            "typing": self.typing.as_ref().map(|l| json!({"text": l.text, "emoji": l.emoji})),
            "viewer_read_at": self.viewer_read,
            "dot_read_at": self.dot_read,
            "messages": messages,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::dots::OpenOrigin;
    use crate::app::dots::tests::connect_fixture_dot;
    use crate::app::dots::tests::install_fixture_dot;
    use crate::app::test_support::make_test_app;
    use pretty_assertions::assert_eq;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn only_presented_foreground_participant_messages_are_exported() -> color_eyre::Result<()>
    {
        let mut app = make_test_app().await;
        let (_server, client) = connect_fixture_dot(&mut app).await?;
        let mut tui = crate::tui::test_support::make_test_tui()?;
        install_fixture_dot(&mut app, &mut tui, client);
        let dots = &mut app.threads.dots;
        let (tx, mut rx) = watch::channel(None);
        assert!(dots.hook.0.set(Some(tx)).is_ok());
        dots.observe(None);
        dots.observe(Some("other"));
        dots.room.as_mut().unwrap().history =
            HistoryState::AwaitingPresentation(OpenOrigin::Conversation);
        dots.observe(Some("room"));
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
                "id": id, "account_user_id": sender, "role":"user",
                "created_at": "2026-12-01T00:00:00Z",
                "content":{"text":"line 1\n行 2", "attachments":[
                    {"type":"file","file_id":"file-1","file":{"name":"a.png","mime_type":"image/png","url":"private"}}
                ]}
            }))?));
        }
        dots.observe(Some("room"));
        let event = rx.borrow_and_update().as_ref().unwrap().event();
        assert_eq!(event["messages"].as_array().unwrap().len(), 2);
        assert_eq!(event["messages"][0]["author"], "self");
        assert_eq!(event["messages"][1]["author"], "dot");
        assert_eq!(
            event["messages"][1]["files"],
            json!([{"id":"file-1","name":"a.png","mime_type":"image/png"}])
        );
        dots.observe(Some("room"));
        assert!(!rx.has_changed()?);

        // A stalled reader must see the latest view, including removals.
        let (writer, mut reader) = UnixStream::pair()?;
        for _ in 0..2 {
            dots.room.as_mut().unwrap().messages.pop();
            dots.observe(Some("room"));
        }
        dots.hook.0.take();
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
}
