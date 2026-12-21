//! A read-only local control stream. The task sees only the presented room's
//! identity. It has no client, message history or AppEvent sender.
use crate::dot::transport::Profile;
use serde_json::Value;
use serde_json::json;
use std::io;
use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

const MAX_LINE: u64 = 4096;

#[derive(Clone, serde::Serialize)]
struct Current {
    dot_id: String,
    room_id: String,
    generation: Uuid,
}

struct Connection {
    room: watch::Sender<Option<Current>>,
    _task: AbortOnDropHandle<()>,
}

pub(super) struct Control(Option<Connection>);

impl Default for Control {
    fn default() -> Self {
        let Some(path) = std::env::var_os("CODEX_DOT_CONTROL_SOCKET").map(PathBuf::from) else {
            return Self::off();
        };
        if !path.is_absolute()
            || std::env::var_os("CODEX_DOT_HOOK_SOCKET").as_deref() == Some(path.as_os_str())
        {
            return Self::off();
        }
        // Resetting the account constructs another default Dot state. Never
        // reconnect a later identity to the original controller.
        static START: Once = Once::new();
        let mut control = Self::off();
        START.call_once(|| {
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return;
            };
            let (room, rx) = watch::channel(None);
            let task = runtime.spawn(async move {
                if let Ok(stream) = UnixStream::connect(path).await {
                    let _ = serve(stream, rx).await;
                }
            });
            control = Self(Some(Connection {
                room,
                _task: AbortOnDropHandle::new(task),
            }));
        });
        control
    }
}

impl Control {
    pub(super) fn off() -> Self {
        Self(None)
    }

    pub(super) fn present(&self, profile: &Profile, generation: Uuid) {
        if let Some(conn) = &self.0 {
            let _ = conn.room.send(Some(Current {
                dot_id: profile.id.clone(),
                room_id: profile.messaging_room_id.clone(),
                generation,
            }));
        }
    }

    pub(super) fn clear(&self, generation: Option<Uuid>) {
        if let Some(conn) = &self.0 {
            conn.room.send_if_modified(|current| {
                if current
                    .as_ref()
                    .is_some_and(|r| generation.is_none_or(|g| g == r.generation))
                {
                    *current = None;
                    return true;
                }
                false
            });
        }
    }
}

fn reply(line: &[u8], ready: &mut bool, room: &watch::Receiver<Option<Current>>) -> Value {
    let Ok(req) = serde_json::from_slice::<Value>(line) else {
        return json!({"id":null,"error":"invalid_json"});
    };
    let Some(id) = req["id"].as_str().filter(|s| !s.trim().is_empty()) else {
        return json!({"id":null,"error":"invalid_id"});
    };
    match req["method"].as_str() {
        Some("initialize") if req["version"] == 1 => {
            *ready = true;
            json!({"id":id,"result":{"version":1,"capabilities":["room.current"]}})
        }
        Some("initialize") => json!({"id":id,"error":"unsupported_version"}),
        Some("room.current") if *ready => {
            let current = room.borrow().clone();
            json!({"id":id,"result":{"room":current}})
        }
        Some("room.current") => json!({"id":id,"error":"not_initialized"}),
        _ => json!({"id":id,"error":"unknown_method"}),
    }
}

async fn serve(stream: UnixStream, room: watch::Receiver<Option<Current>>) -> io::Result<()> {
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
            // EOF or an oversized frame. Never interpret a suffix as a new request.
            return Ok(());
        }
        let mut bytes = serde_json::to_vec(&reply(&line, &mut ready, &room))?;
        bytes.push(b'\n');
        tokio::time::timeout(Duration::from_secs(5), write.write_all(&bytes))
            .await
            .map_err(|_| io::ErrorKind::TimedOut)??;
    }
}

#[cfg(test)]
impl Control {
    pub(super) fn pair() -> io::Result<(Self, UnixStream)> {
        let (client, peer) = UnixStream::pair()?;
        let (room, rx) = watch::channel(None);
        let task = tokio::spawn(async move {
            let _ = serve(client, rx).await;
        });
        Ok((
            Self(Some(Connection {
                room,
                _task: AbortOnDropHandle::new(task),
            })),
            peer,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[tokio::test]
    async fn sequential_protocol_handles_fragments_errors_and_rehandshake() -> io::Result<()> {
        let (_control, mut peer) = Control::pair()?;
        peer.write_all(b"{bad}\n\xff\n{}\n{\"id\":\"one\",").await?;
        peer.write_all(
            br#""method":"room.current"}
{"id":"two","method":"initialize","version":2}
{"id":"three","method":"initialize","version":1}
{"id":"four","method":"initialize","version":1}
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
            json!({"version":1,"capabilities":["room.current"]})
        );
        assert_eq!(replies[6]["result"], replies[5]["result"]);
        assert_eq!(replies[7]["error"], "unsupported_version");
        assert_eq!(replies[8]["error"], "unknown_method");
        assert_eq!(replies[9], json!({"id":"seven","result":{"room":null}}));
        Ok(())
    }

    #[tokio::test]
    async fn oversized_frame_closes_only_control_stream() -> io::Result<()> {
        let (_control, mut peer) = Control::pair()?;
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
            serve(client, rx).await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        Ok(())
    }
}
