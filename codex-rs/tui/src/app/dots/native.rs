//! Read-only projection of the same Room used by the interactive Dot reader.
use super::Client;
use super::HistoryState;
use super::Message;
use super::Profile;
use super::Room;
use super::history::Window;
use super::sync::LiveAdd;
use crate::dot::live::RETRY_INTERVAL;
use crate::dot::live::Subscription;
use crate::dot::live::Update;
use crate::dot::transport::Attachment;
use crate::dot_native::DirectoryError as Error;
use serde_json::Value;
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

/// The view owns the socket. Dropping it discards queued frames and aborts the reader.
pub struct View {
    room: Box<Room>,
    subscription: Subscription,
    early: Vec<Update>,
    retry: tokio::time::Interval,
    revision: u64,
}

pub struct Incoming(Vec<Update>);

impl View {
    pub(crate) async fn open(client: Client, profile: Profile) -> Result<Self, Error> {
        let mut subscription =
            Subscription::messages(client.clone(), profile.messaging_room_id.clone());
        // Fence the HTTP read with the subscription acknowledgement. Keep any adds
        // delivered with that acknowledgement until the first snapshot is published.
        let mut early = Vec::new();
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(batch) = subscription.recv().await {
                let mut ready = false;
                for update in batch.updates {
                    match update {
                        Update::Subscribed { .. } => ready = true,
                        Update::Disconnected => return Err(Error::SubscriptionFailed),
                        other => early.push(other),
                    }
                }
                if ready {
                    return Ok(());
                }
            }
            Err(Error::SubscriptionFailed)
        })
        .await
        .map_err(|_| Error::SubscriptionFailed)??;
        let snapshot = client.snapshot(&profile, None).await.map_err(Error::room)?;
        let mut room = Box::new(Room::new(
            HistoryState::Presented,
            Uuid::new_v4(),
            profile,
            client,
        ));
        room.viewer = snapshot.viewer;
        room.member = snapshot.dot_member;
        room.before = snapshot.page.older();
        room.append_new_messages(snapshot.page.items);
        Ok(Self {
            room,
            subscription,
            early,
            retry: tokio::time::interval(RETRY_INTERVAL),
            revision: 1,
        })
    }

    pub fn id(&self) -> Uuid {
        self.room.generation
    }

    fn project(&self, message: &Message) -> Value {
        let attachments: Vec<_> = message
            .content
            .attachments
            .iter()
            .filter_map(|attachment| {
                let Attachment::File { file_id, file, .. } = attachment else {
                    return None;
                };
                Some(json!({
                    "type":"file", "file_id": file_id,
                    "name": file.as_ref().and_then(|f| f.name.as_deref()),
                    "mime_type": file.as_ref().and_then(|f| f.mime_type.as_deref())
                }))
            })
            .collect();
        let sender = if message.account_user_id.as_ref() == Some(&self.room.viewer) {
            "self"
        } else {
            "dot"
        };
        json!({
            "id":message.id, "sender":sender, "created_at":message.created_at,
            "updated_at":message.updated_at, "text":message.content.text,
            "reply_to_id":message.reply_to.as_ref().map(|reply| &reply.message_id),
            "reply_root_id":message.reply_root_message_id, "attachments":attachments,
        })
    }

    fn snapshot(&self, source: &str) -> Value {
        let messages: Vec<_> = self
            .room
            .messages
            .iter()
            .filter(|m| self.room.is_visible(m))
            .map(|m| self.project(m))
            .collect();
        json!({
            "view_id":self.id(), "revision":self.revision, "source":source,
            "dot_id":self.room.profile.id, "room_id":self.room.profile.messaging_room_id,
            "has_more":self.room.before.is_some(), "messages":messages,
        })
    }

    pub fn initial(&self) -> Value {
        self.snapshot("initial")
    }

    pub async fn current(&self) -> Result<Value, Error> {
        self.room.client.check_login().await.map_err(Error::room)?;
        Ok(self.snapshot("current"))
    }

    pub async fn history(&mut self) -> Result<Value, Error> {
        let room = &mut self.room;
        if let Some(before) = &room.before {
            let page = room
                .client
                .page(&room.profile.messaging_room_id, Some(before))
                .await
                .map_err(Error::room)?;
            room.client.check_login().await.map_err(Error::room)?;
            room.before = page.older().filter(|cursor| cursor != before);
            for message in &page.items {
                room.sync.announced.remove(&message.id);
            }
            room.append_new_messages(page.items);
            self.revision += 1;
        } else {
            room.client.check_login().await.map_err(Error::room)?;
        }
        Ok(self.snapshot("history"))
    }

    /// Only the receive participates in select! so stdin cannot cancel a merge.
    pub async fn recv(&mut self) -> Option<Incoming> {
        if !self.early.is_empty() {
            return Some(Incoming(std::mem::take(&mut self.early)));
        }
        loop {
            tokio::select! {
                batch = self.subscription.recv() => return batch.map(|batch| Incoming(batch.updates)),
                _ = self.retry.tick(), if !self.room.sync.announced.is_empty() => {
                    if self.room.sync.pending_announcements() {
                        return Some(Incoming(vec![Update::Refresh]));
                    }
                }
            }
        }
    }

    pub async fn apply(&mut self, incoming: Incoming) -> Result<Vec<Value>, Error> {
        let mut events = Vec::new();
        let mut refresh = false;
        for update in incoming.0 {
            match update {
                Update::Added(Some(added)) => {
                    if added.id.starts_with("local:")
                        || added.account_user_id.as_ref().is_some_and(|sender| {
                            sender != &self.room.viewer && sender != &self.room.member
                        })
                    {
                        continue;
                    }
                    let body = match self.room.classify_add(added) {
                        LiveAdd::Merge(body) => body,
                        LiveAdd::Replay => continue,
                        LiveAdd::Read => {
                            refresh = true;
                            continue;
                        }
                    };
                    let id = body.id.clone();
                    self.room.store_messages([*body], Window::Room);
                    self.room.messages.sort_by_key(|m| m.created_at);
                    if let Some(row) = self.room.messages.iter().find(|m| m.id == id)
                        && self.room.is_visible(row)
                    {
                        self.revision += 1;
                        events.push(json!({
                            "jsonrpc":"2.0", "method":"dot/message",
                            "params":{"view_id":self.id(),"revision":self.revision,"source":"live",
                                "room_id":self.room.profile.messaging_room_id,"op":"upsert","message":self.project(row)}
                        }));
                    }
                }
                Update::Changed(_) | Update::Refresh | Update::Added(None) => refresh = true,
                Update::Disconnected => return Err(Error::SubscriptionFailed),
                _ => {}
            }
        }
        if refresh {
            let fresh = self
                .room
                .client
                .snapshot(&self.room.profile, None)
                .await
                .map_err(Error::room)?;
            if fresh.viewer != self.room.viewer || fresh.dot_member != self.room.member {
                return Err(Error::IdentityMismatch);
            }
            // A lagging HTTP page should not keep publishing the same recovery snapshot.
            let previous =
                (!self.room.sync.announced.is_empty()).then(|| self.room.messages.clone());
            self.room.store_messages(fresh.page.items, Window::Room);
            self.room.messages.sort_by_key(|m| m.created_at);
            self.retry.reset();
            if previous.as_ref() != Some(&self.room.messages) {
                self.revision += 1;
                events.push(
                    json!({"jsonrpc":"2.0","method":"dot/snapshot","params":self.snapshot("recovery")}),
                );
            }
        }
        if !events.is_empty() {
            self.room.client.check_login().await.map_err(Error::room)?;
        }
        Ok(events)
    }
}
