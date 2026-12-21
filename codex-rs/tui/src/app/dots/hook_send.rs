//! A single outstanding external text send. The TUI owns the attempt, the
//! credential check, and all delivery/reconciliation work.
use super::Control;
use super::Current;
use super::respond;
use crate::app::App;
use crate::app::dots::HistoryState;
use crate::app::dots::Room;
use crate::app_event::AppEvent;
use crate::app_server_session::AppServerSession;
use crate::dot::Event;
use crate::dot::HookSend;
use crate::tui::Tui;
use serde_json::Value;
use serde_json::json;
use std::collections::HashSet;
use std::io;
use std::time::Duration;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::oneshot;
use tokio::time::timeout;
use uuid::Uuid;

pub(super) struct Pending {
    attempt: Uuid,
    generation: Uuid,
    confirmed: oneshot::Sender<String>,
}

pub(super) async fn request(
    id: &str,
    req: &Value,
    current: Option<Current>,
    sent: &mut HashSet<String>,
    write: &mut OwnedWriteHalf,
) -> io::Result<Value> {
    let failed = |reason: &str| json!({"id":id,"result":{"status":"failed","reason":reason}});
    let (Some(room), Some(generation), Some(text)) = (
        req["room_id"].as_str(),
        req["generation"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok()),
        req["text"].as_str(),
    ) else {
        return Ok(failed("invalid_params"));
    };
    // Reject a request with an unsupported reply or attachment instead of
    // silently sending the caption as a standalone message.
    if text.trim().is_empty()
        || req.as_object().is_some_and(|fields| {
            fields.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "id" | "method" | "room_id" | "generation" | "text"
                )
            })
        })
    {
        return Ok(failed("invalid_params"));
    }
    if sent.contains(id) {
        return Ok(json!({"id":id,"error":"duplicate_id"}));
    }
    let Some(tx) = current
        .filter(|c| c.room_id == room && c.generation == generation)
        .and_then(|c| c.dispatch)
    else {
        return Ok(failed("stale_room"));
    };
    let (accepted, queued) = oneshot::channel();
    let (confirmed, delivered) = oneshot::channel();
    tx.send(AppEvent::Dot(Event::HookSend(HookSend {
        room: room.to_owned(),
        generation,
        text: text.to_owned(),
        accepted,
        confirmed,
    })));
    let attempt = match timeout(Duration::from_secs(5), queued).await {
        Ok(Ok(Ok(attempt))) => attempt,
        Ok(Ok(Err(reason))) => return Ok(failed(reason)),
        _ => {
            sent.insert(id.to_owned());
            return Ok(json!({"id":id,"result":{"status":"unknown"}}));
        }
    };
    sent.insert(id.to_owned());
    respond(
        write,
        &json!({"id":id,"result":{"status":"accepted","attempt_id":attempt}}),
    )
    .await?;
    Ok(match timeout(Duration::from_secs(60), delivered).await {
        Ok(Ok(message)) => {
            json!({"id":id,"result":{"status":"confirmed","attempt_id":attempt,"message_id":message}})
        }
        _ => json!({"id":id,"result":{"status":"unknown","attempt_id":attempt}}),
    })
}

impl HookSend {
    pub(in crate::app::dots) fn submit(
        self,
        app: &mut App,
        tui: &mut Tui,
        server: &AppServerSession,
    ) -> bool {
        if self.accepted.is_closed() {
            return false;
        }
        let result = app.send_hook_text(
            tui,
            server,
            self.room,
            self.generation,
            self.text,
            self.confirmed,
        );
        let queued = result.is_ok();
        let _ = self.accepted.send(result);
        queued
    }
}

impl App {
    fn send_hook_text(
        &mut self,
        tui: &mut Tui,
        server: &AppServerSession,
        key: String,
        generation: Uuid,
        text: String,
        confirmed: oneshot::Sender<String>,
    ) -> Result<Uuid, &'static str> {
        // Query and dispatch are separate events. The official queue can also
        // address parked rooms, so require this exact foreground presentation.
        let dots = &self.threads.dots;
        let conn = dots.hook.control.0.as_ref().ok_or("stale_room")?;
        let room = dots.room.as_ref().ok_or("stale_room")?;
        if !self.dot_is_active()
            || self.chat_widget.dot_room.as_ref() != Some(&key)
            || self.chat_widget.opening_dot.is_some()
            || room.history != HistoryState::Presented
            || room.viewer.is_empty()
            || room.generation != generation
            || room.profile.messaging_room_id != key
            || !conn
                .room
                .borrow()
                .as_ref()
                .is_some_and(|c| c.generation == generation && c.dispatch.is_some())
        {
            return Err("stale_room");
        }
        if !self.chat_widget.composer_is_empty()
            || self.chat_widget.dot_reply.is_some()
            || self.chat_widget.dot_retry_draft.is_some()
            || !room.retries.is_empty()
        {
            return Err("draft_conflict");
        }
        if !room.pending_sends.is_empty() {
            return Err("busy");
        }
        self.send_dot_message(tui, server, key, text.into(), None, None);
        let dots = &mut self.threads.dots;
        let attempt = dots
            .room
            .as_ref()
            .and_then(|r| r.pending_sends.last())
            .ok_or("not_queued")?
            .attempt;
        if let Some(conn) = &mut dots.hook.control.0 {
            conn.pending = Some(Pending {
                attempt,
                generation,
                confirmed,
            });
        }
        Ok(attempt)
    }
}

impl Control {
    pub(in crate::app::dots::hook) fn observe_send(&mut self, room: &Room) {
        let Some(conn) = &mut self.0 else { return };
        let Some(pending) = conn.pending.as_ref() else {
            return;
        };
        if room.generation != pending.generation || pending.confirmed.is_closed() {
            conn.pending = None;
            return;
        }
        // Both a successful POST and a live/history echo retire pending_sends.
        // Consult the merged room once, only after the official queue retires it.
        if room
            .pending_sends
            .iter()
            .any(|p| p.attempt == pending.attempt)
        {
            return;
        }
        let Some(pending) = conn.pending.take() else {
            return;
        };
        let request = pending.attempt.to_string();
        if let Some(message) = room.messages.iter().rev().find(|m| {
            m.request_id.as_deref() == Some(request.as_str())
                && m.account_user_id.as_deref() == Some(&room.viewer)
                && m.is_confirmed_participant_message(&room.viewer, &room.member)
        }) {
            let _ = pending.confirmed.send(message.id.clone());
        }
    }
}
