//! Opt-in observer of the foreground room after the TUI has applied a Dot event.
//! Only the latest view matters. Never wait for a reader on the UI task.
#[path = "hook_control.rs"]
mod control;

use super::HistoryState;
use super::State;
use crate::dot::Event;
use crate::dot::live::Update;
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

type Latest = Option<Arc<Frame>>;

struct Frame {
    sequence: u64,
    generation: Uuid,
    source: Source,
    view: Option<View>,
}

#[derive(serde::Serialize, PartialEq)]
#[serde(tag = "source", rename_all = "snake_case")]
pub(super) enum Source {
    Open,
    Resume,
    History,
    Reconcile,
    Send,
    State,
    Subscribed { gap: bool },
    Disconnected,
    Push { push_ids: Vec<String> },
    Parked,
    Closed,
    Disabled,
    LoginChanged,
}

impl Frame {
    fn event(&self) -> Value {
        let mut event = self
            .view
            .as_ref()
            .map_or_else(|| json!({"event":"dot.inactive"}), View::event);
        event["version"] = json!(2);
        event["sequence"] = json!(self.sequence);
        event["generation"] = json!(self.generation);
        event["origin"] = json!(self.source);
        event
    }
}

pub(super) struct Hook {
    output: OnceCell<Option<watch::Sender<Latest>>>,
    control: Option<control::Control>,
}

#[derive(PartialEq)]
struct View {
    dot_id: String,
    room_id: String,
    viewer: String,
    messages: Vec<Arc<Message>>,
    typing: Option<crate::dot::typing::Label>,
    activity: Option<&'static str>,
    viewer_read: Option<chrono::DateTime<chrono::Utc>>,
    dot_read: Option<chrono::DateTime<chrono::Utc>>,
}

impl Default for Hook {
    fn default() -> Self {
        Self {
            output: OnceCell::new(),
            control: control::Control::start(),
        }
    }
}

impl Hook {
    fn sender(&self) -> Option<&watch::Sender<Latest>> {
        let tx = self.output.get()?.as_ref()?;
        if tx.is_closed() {
            if tx.borrow().is_some() {
                tx.send_replace(None);
            }
            return None;
        }
        Some(tx)
    }

    // Only retire the generation last exposed on this stream. A parked room
    // can lose membership while another room is already in the foreground.
    fn inactive(&mut self, generation: Option<Uuid>, source: Source) {
        if let Some(control) = &self.control {
            control.clear(generation);
        }
        let Some(tx) = self.sender() else { return };
        let Some(last) = tx.borrow().clone() else {
            return;
        };
        if generation.is_some_and(|g| g != last.generation)
            || last.source == source
            || (source == Source::Parked && last.view.is_none())
        {
            return;
        }
        tx.send_replace(Some(Arc::new(Frame {
            sequence: last.sequence + 1,
            generation: last.generation,
            source,
            view: None,
        })));
    }

    pub(super) fn park(&mut self) {
        self.inactive(None, Source::Parked);
    }

    pub(super) fn close(&mut self, generation: Uuid) {
        self.inactive(Some(generation), Source::Closed);
    }

    pub(super) fn disabled(&mut self) {
        self.inactive(None, Source::Disabled);
    }

    pub(super) fn logged_out(&mut self) -> Self {
        self.inactive(None, Source::LoginChanged);
        // Never attach the next account to the previous listener.
        Self {
            output: OnceCell::from(None),
            control: None,
        }
    }
}

impl State {
    // Capture just the inputs that handle_dot consumes. The final snapshot
    // always comes from the room after the official handler has run.
    pub(super) fn source(&self, event: &Event) -> Source {
        let Some(room) = &self.room else {
            return Source::State;
        };
        match event {
            Event::PresentHistory(id, snapshot) if *id == room.generation => {
                if snapshot.is_some() {
                    Source::Open
                } else {
                    Source::Resume
                }
            }
            Event::Older(id, Ok(_)) if *id == room.generation => Source::History,
            Event::PageUpdated(id, Ok(_)) | Event::Refreshed(id, Ok(_))
                if *id == room.generation =>
            {
                Source::Reconcile
            }
            Event::Sent {
                generation,
                result: Ok(_),
                ..
            } if *generation == room.sends.generation => Source::Send,
            Event::Live(id, batch) if *id == room.generation && self.hook.sender().is_some() => {
                let mut push_ids = Vec::new();
                for update in &batch.updates {
                    match update {
                        // Official catchups share a batch with Subscribed.
                        Update::Subscribed { gap } => return Source::Subscribed { gap: *gap },
                        Update::Disconnected => return Source::Disconnected,
                        Update::Added(Some(add))
                            if add.body.is_some()
                                && !room.messages.iter().any(|m| m.id == add.id)
                                && !push_ids.contains(&add.id) =>
                        {
                            push_ids.push(add.id.clone())
                        }
                        _ => {}
                    }
                }
                Source::Push { push_ids }
            }
            _ => Source::State,
        }
    }

    pub(super) fn observe(
        &mut self,
        active: Option<&str>,
        mut source: Source,
        tx: &crate::app_event_sender::AppEventSender,
    ) {
        let Some(room) = &self.room else { return };
        if room.history != HistoryState::Presented
            || active != Some(room.profile.messaging_room_id.as_str())
        {
            return;
        }
        if matches!(source, Source::Open | Source::Resume)
            && let Some(control) = &self.hook.control
        {
            control.present(&room.profile, room.generation, tx);
        }
        self.hook.output.get_or_init(start);
        let Some(tx) = self.hook.sender() else { return };
        let last = tx.borrow().clone();
        let prior = last
            .as_ref()
            .filter(|f| f.generation == room.generation)
            .and_then(|f| f.view.as_ref());
        if prior.is_none() && !matches!(source, Source::Open | Source::Resume) {
            return;
        }
        let view = View {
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
        if prior == Some(&view)
            && !matches!(
                source,
                Source::Subscribed { .. } | Source::Disconnected | Source::Open | Source::Resume
            )
        {
            return;
        }
        if let Source::Push { push_ids } = &mut source {
            // A push is a transport observation, never proof of a reply to
            // this client. Exclude self echoes and anything the TUI hid.
            push_ids.retain(|id| {
                view.messages
                    .iter()
                    .any(|m| m.id == *id && m.account_user_id.as_deref() == Some(&room.member))
            });
            if push_ids.is_empty() {
                source = Source::State;
            }
        }
        tx.send_replace(Some(Arc::new(Frame {
            sequence: last.as_ref().map_or(1, |f| f.sequence + 1),
            generation: room.generation,
            source,
            view: Some(view),
        })));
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
        let frame = rx.borrow_and_update().clone();
        if let Some(frame) = frame {
            write_line(&mut stream, &frame.event()).await?;
        }
    }
    Ok(())
}

async fn write_line(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    value: &Value,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    tokio::time::timeout(std::time::Duration::from_secs(5), stream.write_all(&line))
        .await
        .map_err(|_| std::io::ErrorKind::TimedOut)?
}

impl View {
    fn event(&self) -> Value {
        let messages: Vec<_> = self
            .messages
            .iter()
            .map(|m| {
                let mine = m.account_user_id.as_deref() == Some(&self.viewer);
                let files: Vec<_> = m
                    .content
                    .attachments
                    .iter()
                    .filter_map(|a| {
                        let Attachment::File { file_id, file, .. } = a else {
                            return None;
                        };
                        Some(json!({
                            "id": file_id,
                            "name": file.as_ref().and_then(|f| f.name.as_deref()),
                            "mime_type": file.as_ref().and_then(|f| f.mime_type.as_deref()),
                        }))
                    })
                    .collect();
                json!({
                    "id": m.id,
                    "request_id": if mine { m.request_id.as_deref() } else { None },
                    "author": if mine { "self" } else { "dot" },
                    "created_at": m.created_at,
                    "updated_at": m.updated_at,
                    "text": m.content.text,
                    "reply_to": m.reply_to.as_ref().map(|r| &r.message_id),
                    "reply_root": m.reply_root_message_id,
                    "files": files,
                })
            })
            .collect();
        json!({
            "event": "dot.snapshot",
            "dot_id": self.dot_id,
            "room_id": self.room_id,
            "activity": self.activity,
            "typing": self.typing.as_ref().map(|l| json!({"text": l.text, "emoji": l.emoji})),
            "viewer_read_at": self.viewer_read,
            "dot_read_at": self.dot_read,
            "messages": messages,
        })
    }
}

#[cfg(test)]
#[path = "hook_tests.rs"]
mod tests;
