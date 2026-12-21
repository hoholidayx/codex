//! Translate one control line to a TUI action. Delivery stays with the TUI.
use crate::app::App;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::app_server_session::AppServerSession;
use crate::dot::Event;
use crate::dot::HookSend;
use crate::dot::transport::Profile;
use crate::dot::transport::ReplyTo;
use crate::tui::Tui;
use serde_json::Value;
use serde_json::json;
use std::io;
use std::path::PathBuf;
use std::sync::Once;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncReadExt;
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

const MAX_LINE: u64 = 4096;

#[derive(serde::Serialize)]
struct Current {
    dot_id: String,
    room_id: String,
    generation: Uuid,
    #[serde(skip)]
    dispatch: AppEventSender,
}

pub(super) struct Control {
    room: watch::Sender<Option<Current>>,
    _task: AbortOnDropHandle<()>,
}

impl Control {
    pub(super) fn start() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("CODEX_DOT_CONTROL_SOCKET")?);
        if !path.is_absolute()
            || std::env::var_os("CODEX_DOT_HOOK_SOCKET").as_deref() == Some(path.as_os_str())
        {
            return None;
        }
        // A new account constructs a new default State. Don't reconnect it.
        static START: Once = Once::new();
        let mut control = None;
        START.call_once(|| {
            let send = std::env::var_os("CODEX_DOT_ALLOW_SEND").is_some_and(|v| v == "1");
            control = Some(Self::connect(UnixStream::connect(path), send));
        });
        control
    }

    fn connect(
        stream: impl Future<Output = io::Result<UnixStream>> + Send + 'static,
        send: bool,
    ) -> Self {
        let (room, rx) = watch::channel(None);
        let task = tokio::spawn(async move {
            if let Ok(stream) = stream.await {
                let _ = serve(stream, rx, send).await;
            }
        });
        Self {
            room,
            _task: AbortOnDropHandle::new(task),
        }
    }

    pub(super) fn present(&self, profile: &Profile, generation: Uuid, tx: &AppEventSender) {
        let _ = self.room.send(Some(Current {
            dot_id: profile.id.clone(),
            room_id: profile.messaging_room_id.clone(),
            generation,
            dispatch: tx.clone(),
        }));
    }

    pub(super) fn clear(&self, generation: Option<Uuid>) {
        if generation.is_none_or(|g| {
            self.room
                .borrow()
                .as_ref()
                .is_some_and(|r| r.generation == g)
        }) {
            let _ = self.room.send(None);
        }
    }

    #[cfg(test)]
    pub(super) fn pair(send: bool) -> io::Result<(Option<Self>, UnixStream)> {
        let (client, peer) = UnixStream::pair()?;
        Ok((
            Some(Self::connect(std::future::ready(Ok(client)), send)),
            peer,
        ))
    }
}

async fn serve(
    stream: UnixStream,
    room: watch::Receiver<Option<Current>>,
    send: bool,
) -> io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    let mut ready = false;
    loop {
        line.clear();
        (&mut reader)
            .take(MAX_LINE)
            .read_until(b'\n', &mut line)
            .await?;
        if !line.ends_with(b"\n") {
            return Ok(());
        }
        let response = match serde_json::from_slice::<Value>(&line) {
            Err(_) => json!({"id":null,"error":"invalid_json"}),
            Ok(req) if req["id"].as_str().is_none_or(|s| s.trim().is_empty()) => {
                json!({"id":null,"error":"invalid_id"})
            }
            Ok(req) => {
                let id = &req["id"];
                match req["method"].as_str() {
                    Some("initialize") if req["version"] == 2 => {
                        ready = true;
                        let mut capabilities = vec!["room.current"];
                        if send {
                            capabilities.extend(["message.send", "message.send.reply_to"]);
                        }
                        json!({"id":id,"result":{"version":2,"capabilities":capabilities}})
                    }
                    Some("initialize") => json!({"id":id,"error":"unsupported_version"}),
                    _ if !ready => json!({"id":id,"error":"not_initialized"}),
                    Some("room.current") => json!({"id":id,"result":{"room":*room.borrow()}}),
                    Some("message.send") if send => match dispatch(&req, &room).await {
                        Ok(request) => json!({"id":id,"result":{"request_id":request}}),
                        Err(reason) => json!({"id":id,"error":reason}),
                    },
                    _ => json!({"id":id,"error":"unknown_method"}),
                }
            }
        };
        super::write_line(&mut write, &response).await?;
    }
}

async fn dispatch(
    req: &Value,
    room: &watch::Receiver<Option<Current>>,
) -> Result<Uuid, &'static str> {
    let (Some(key), Some(generation), Some(text)) = (
        req["room_id"].as_str(),
        req["generation"].as_str().and_then(|s| s.parse().ok()),
        req["text"].as_str().filter(|s| !s.trim().is_empty()),
    ) else {
        return Err("invalid_params");
    };
    // Do not silently turn an invalid quote or an attachment into plain text.
    let reply_to = match req.get("reply_to") {
        None => None,
        Some(Value::String(id)) if !id.trim().is_empty() => Some(id.clone()),
        _ => return Err("invalid_params"),
    };
    if req.as_object().is_some_and(|obj| {
        obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "id" | "method" | "room_id" | "generation" | "text" | "reply_to"
            )
        })
    }) {
        return Err("invalid_params");
    }
    let (accepted, queued) = oneshot::channel();
    room.borrow()
        .as_ref()
        .ok_or("stale_room")?
        .dispatch
        .send(AppEvent::Dot(Event::HookSend(HookSend {
            room: key.to_owned(),
            generation,
            text: text.to_owned(),
            reply_to,
            accepted,
        })));
    queued.await.map_err(|_| "unavailable")?
}

impl HookSend {
    pub(in crate::app::dots) fn submit(
        self,
        app: &mut App,
        tui: &mut Tui,
        server: &AppServerSession,
    ) -> bool {
        let result = self.enqueue(app, tui, server);
        let queued = result.is_ok();
        let _ = self.accepted.send(result);
        queued
    }

    fn enqueue(
        &self,
        app: &mut App,
        tui: &mut Tui,
        server: &AppServerSession,
    ) -> Result<Uuid, &'static str> {
        let dots = &app.threads.dots;
        let room = dots.room.as_ref().ok_or("stale_room")?;
        // The official queue also accepts parked rooms. Bind only at dispatch.
        let control = dots.hook.control.as_ref().ok_or("stale_room")?;
        if room.generation != self.generation
            || app.chat_widget.opening_dot.is_some()
            || !control
                .room
                .borrow()
                .as_ref()
                .is_some_and(|r| r.generation == self.generation && r.room_id == self.room)
        {
            return Err("stale_room");
        }
        if !app.chat_widget.composer_is_empty() || app.chat_widget.dot_reply.is_some() {
            return Err("draft_conflict");
        }
        let reply = if let Some(id) = &self.reply_to {
            // Passing an invalid external ID into send_dot_message installs a retry draft.
            let parent = room
                .messages
                .iter()
                .find(|m| m.id == *id && room.can_send_reply(m))
                .ok_or("reply_unavailable")?;
            Some(ReplyTo {
                message_id: parent.id.clone(),
                composer_author: Some(room.profile.display_name.clone()),
                composer_root: None,
                message: None,
            })
        } else {
            None
        };
        // TUI dispatch is synchronous. Only the newly appended entry belongs to this call.
        let index = room.pending_sends.len();
        app.send_dot_message(
            tui,
            server,
            self.room.clone(),
            self.text.clone().into(),
            reply,
            None,
        );
        app.threads
            .dots
            .room
            .as_ref()
            .and_then(|r| r.pending_sends.get(index))
            .map(|p| p.attempt)
            .ok_or("not_queued")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn sequential_protocol_handles_fragments_errors_and_rehandshake() -> io::Result<()> {
        let (_control, mut peer) = Control::pair(false)?;
        peer.write_all(b"{bad}\n\xff\n{}\n{\"id\":\"one\",").await?;
        peer.write_all(
            br#""method":"room.current"}
{"id":"two","method":"initialize","version":9}
{"id":"three","method":"initialize","version":2}
{"id":"four","method":"initialize","version":2}
{"id":"five","method":"initialize","version":0}
{"id":"six","method":"send","text":"never echo"}
{"id":"seven","method":"room.current"}
{"id":"eight","method":"room.current"}"#,
        )
        .await?;
        peer.shutdown().await?;
        let mut responses = String::new();
        peer.read_to_string(&mut responses).await?;
        assert!(!responses.contains("never echo"));
        let replies: Vec<Value> = responses
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 10);
        assert_eq!(replies[0], json!({"id":null,"error":"invalid_json"}));
        assert_eq!(replies[1], replies[0]);
        assert_eq!(replies[2]["error"], "invalid_id");
        assert_eq!(replies[3], json!({"id":"one","error":"not_initialized"}));
        assert_eq!(replies[4]["error"], "unsupported_version");
        assert_eq!(
            replies[5]["result"],
            json!({"version":2,"capabilities":["room.current"]})
        );
        assert_eq!(replies[6]["result"], replies[5]["result"]);
        assert_eq!(replies[7]["error"], "unsupported_version");
        assert_eq!(replies[8]["error"], "unknown_method");
        assert_eq!(replies[9], json!({"id":"seven","result":{"room":null}}));
        Ok(())
    }

    #[tokio::test]
    async fn oversized_frame_closes_only_control_stream() -> io::Result<()> {
        let (_control, mut peer) = Control::pair(false)?;
        peer.write_all(&[b'x'; MAX_LINE as usize]).await?;
        assert_eq!(peer.read(&mut [0; 1]).await?, 0);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_controller_times_out() -> io::Result<()> {
        let (client, mut peer) = UnixStream::pair()?;
        client.writable().await?;
        while client.try_write(&[0; 8192]).is_ok() {}
        peer.write_all(b"{}\n").await?;
        peer.shutdown().await?;
        let (_room, rx) = watch::channel(None);
        assert_eq!(
            serve(client, rx, false).await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        Ok(())
    }
}
