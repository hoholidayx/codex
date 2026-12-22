//! Translate one control line to a TUI action. Delivery stays with the TUI.
use crate::app::App;
use crate::app::dots::Room;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::app_server_session::AppServerSession;
use crate::dot::Event;
use crate::dot::HookSend;
use crate::dot::transport::Client;
use crate::dot::transport::MAX_IMAGES;
use crate::dot::transport::ReplyTo;
use crate::tui::Tui;
use codex_protocol::user_input::TextElement;
use serde_json::Value;
use serde_json::json;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Once;
use tempfile::TempPath;
use tokio::io::AsyncBufReadExt;
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

#[derive(serde::Serialize)]
struct Current {
    dot_id: String,
    room_id: String,
    generation: Uuid,
    #[serde(skip)]
    dispatch: AppEventSender,
    #[serde(skip)]
    client: Client,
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

    pub(super) fn present(&self, room: &Room, tx: &AppEventSender) {
        let _ = self.room.send(Some(Current {
            dot_id: room.profile.id.clone(),
            room_id: room.profile.messaging_room_id.clone(),
            generation: room.generation,
            client: room.client.clone(),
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
    mut room: watch::Receiver<Option<Current>>,
    send: bool,
) -> io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut ready = false;
    let dir = std::env::var_os("CODEX_DOT_IMAGE_DIR").and_then(|d| std::path::absolute(d).ok());
    let mut files = Vec::new();
    loop {
        let mut line = Vec::new();
        loop {
            tokio::select! {
                biased;
                Ok(()) = room.changed() => files.clear(),
                n = reader.read_until(b'\n', &mut line) => { n?; break; }
            }
        }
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
                        if dir.is_some() {
                            capabilities.push("image.download");
                        }
                        if send {
                            capabilities.extend([
                                "message.send",
                                "message.send.reply_to",
                                "message.send.image",
                                "message.send.paste",
                            ]);
                        }
                        json!({"id":id,"result":{"version":2,"capabilities":capabilities}})
                    }
                    Some("initialize") => json!({"id":id,"error":"unsupported_version"}),
                    _ if !ready => json!({"id":id,"error":"not_initialized"}),
                    Some("room.current") => json!({"id":id,"result":{"room":*room.borrow()}}),
                    Some("image.download") if let Some(dir) = &dir => {
                        // Drop an in-flight GET on park or switch, even if the room later resumes.
                        let mut scope = room.clone();
                        let result = tokio::select! {
                            biased;
                            _ = scope.changed() => Err("stale_room"),
                            // Observe EOF without consuming the next command.
                            Ok([]) | Err(_) = reader.fill_buf() => return Ok(()),
                            result = download(&req, &room, dir) => result,
                        };
                        match result {
                            Ok(path) => {
                                let reply = json!({"id":id,"result":{"file_id":req["file_id"],"path":path.to_path_buf()}});
                                files.push(path);
                                reply
                            }
                            Err(reason) => json!({"id":id,"error":reason}),
                        }
                    }
                    Some("message.send" | "message.send.paste") if send => {
                        match dispatch(&req, &room).await {
                            Ok(request) => json!({"id":id,"result":{"request_id":request}}),
                            Err(reason) => json!({"id":id,"error":reason}),
                        }
                    }
                    _ => json!({"id":id,"error":"unknown_method"}),
                }
            }
        };
        super::write_line(&mut write, &response).await?;
    }
}

fn target(req: &Value) -> Result<(&str, Uuid), &'static str> {
    let key = req["room_id"].as_str().ok_or("invalid_params")?;
    let generation = req["generation"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or("invalid_params")?;
    Ok((key, generation))
}

async fn download(
    req: &Value,
    room: &watch::Receiver<Option<Current>>,
    dir: &Path,
) -> Result<TempPath, &'static str> {
    let (key, generation) = target(req)?;
    let file = req["file_id"].as_str().ok_or("invalid_params")?;
    let client = room
        .borrow()
        .as_ref()
        .filter(|r| r.room_id == key && r.generation == generation)
        .ok_or("stale_room")?
        .client
        .clone();
    let bytes = client
        .download_image(key, file)
        .await
        .ok_or("image_unavailable")?;
    let dir = dir.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let ext = image::guess_format(&bytes)
            .ok()
            .and_then(|f| f.extensions_str().first().copied())
            .unwrap_or("img");
        let mut out = tempfile::Builder::new()
            .suffix(&format!(".{ext}"))
            .tempfile_in(dir)?;
        out.write_all(&bytes)?;
        Ok::<_, io::Error>(out.into_temp_path())
    })
    .await
    .map_err(|_| "write_failed")?
    .map_err(|_| "write_failed")
}

async fn dispatch(
    req: &Value,
    room: &watch::Receiver<Option<Current>>,
) -> Result<Uuid, &'static str> {
    let (key, generation) = target(req)?;
    let images = match req.get("images") {
        None => Vec::new(),
        Some(Value::Array(paths)) if (1..=MAX_IMAGES).contains(&paths.len()) => paths
            .iter()
            .map(|path| match path {
                Value::String(path) if !path.is_empty() => Ok(PathBuf::from(path)),
                _ => Err("invalid_params"),
            })
            .collect::<Result<_, _>>()?,
        _ => return Err("invalid_params"),
    };
    let text = match req.get("text") {
        None => None,
        Some(Value::String(text)) if !images.is_empty() || !text.trim().is_empty() => {
            Some(text.clone())
        }
        _ => return Err("invalid_params"),
    };
    let mut draft = crate::chatwidget::create_initial_user_message(text, images, vec![])
        .ok_or("invalid_params")?;
    // Do not silently turn an invalid quote or an attachment into plain text.
    let reply_to = match req.get("reply_to") {
        None => None,
        Some(Value::String(id)) if !id.trim().is_empty() => Some(id.clone()),
        _ => return Err("invalid_params"),
    };
    if req.get("attachments").is_some() || req.get("files").is_some() {
        return Err("invalid_params");
    }
    let tx = room.borrow().as_ref().ok_or("stale_room")?.dispatch.clone();
    // The official draft can outlive both the caller's files and the control connection.
    if req["method"] == "message.send.paste" {
        let pasted = tx.pasted_images.clone();
        draft = tokio::task::spawn_blocking(move || {
            for image in &mut draft.local_images {
                image.path = pasted.copy(std::fs::File::open(&image.path)?, &image.path)?;
            }
            Ok::<_, io::Error>(draft)
        })
        .await
        .map_err(|_| "unavailable")?
        .map_err(|_| "image_unavailable")?;
    }
    let (accepted, queued) = oneshot::channel();
    tx.send(AppEvent::Dot(Event::HookSend(HookSend {
        room: key.to_owned(),
        generation,
        draft: Box::new(draft),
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
                .reply_parent(id)
                .filter(|parent| room.can_send_reply(parent))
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
        // A restored composer prunes attachments without owned placeholder spans.
        // Keep the original control text separate from the editable draft.
        let mut draft = (*self.draft).clone();
        for image in &draft.local_images {
            let start = draft.text.len();
            draft.text.push_str(&image.placeholder);
            draft.text_elements.push(TextElement::new(
                (start..draft.text.len()).into(),
                Some(image.placeholder.clone()),
            ));
        }
        app.enqueue_dot_message(
            tui,
            server,
            self.room.clone(),
            (draft, self.draft.text.clone()),
            reply,
            None,
        );
        app.threads
            .dots
            .room
            .as_ref()
            .and_then(|r| r.pending_sends.get(index))
            // For images, attempt only identifies the local upload worker.
            .map(|p| p.retry.request)
            .ok_or("not_queued")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use tokio::io::AsyncReadExt;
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
    async fn long_control_line_preserves_the_following_request() -> io::Result<()> {
        let (_control, mut peer) = Control::pair(false)?;
        let id = "图".repeat(4096);
        let init = json!({"id":id,"method":"initialize","version":2});
        peer.write_all(format!("{init}\n").as_bytes()).await?;
        peer.write_all(b"{\"id\":\"next\",\"method\":\"room.current\"}\n")
            .await?;
        peer.shutdown().await?;
        let mut lines = BufReader::new(peer).lines();
        let first: Value = serde_json::from_str(&lines.next_line().await?.unwrap())?;
        let second: Value = serde_json::from_str(&lines.next_line().await?.unwrap())?;
        assert_eq!(first["id"], id);
        assert_eq!(second, json!({"id":"next","result":{"room":null}}));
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
