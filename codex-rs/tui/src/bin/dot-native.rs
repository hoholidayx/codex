//! Standalone Dot stdio endpoint. The handshake needs no TUI, account or network.
use codex_tui::dot_native::Directory;
use codex_tui::dot_native::DirectoryError;
use codex_tui::dot_native::View;
use serde_json::Value;
use serde_json::json;
use std::io;
use std::io::Write;
use tokio::io::AsyncBufRead;
use tokio::io::AsyncBufReadExt;
use tokio::io::BufReader;
use tokio::sync::OnceCell;

const PROTOCOL_VERSION: u64 = 1;
type Failure = (i32, &'static str);
const UNKNOWN: Failure = (-32601, "Method not found");
const STALE: Failure = (-32021, "Unknown view");

fn failure(reason: DirectoryError) -> Failure {
    match reason {
        DirectoryError::Unavailable => (-32010, "Directory unavailable"),
        DirectoryError::LoginRequired => (-32011, "ChatGPT login required"),
        DirectoryError::IdentityMismatch => (-32012, "Account mismatch"),
        DirectoryError::LoginExpired => (-32013, "Login expired"),
        DirectoryError::CatalogFailed => (-32014, "Catalog request failed"),
        DirectoryError::RoomUnavailable => (-32020, "Room unavailable"),
        DirectoryError::SubscriptionFailed => (-32023, "Subscription unavailable"),
    }
}

fn error(id: &Value, (code, message): Failure) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[derive(Clone, Copy)]
enum Mode {
    Offline,
    Directory,
    ReadOnly,
}

impl Mode {
    fn handshake(self) -> Value {
        let (mode, capabilities): (_, &[&str]) = match self {
            Self::Offline => ("offline", &[]),
            Self::Directory => ("directory", &["dot/list"]),
            Self::ReadOnly => (
                "read_only",
                &[
                    "dot/list",
                    "dot/open",
                    "dot/snapshot",
                    "dot/history",
                    "dot/message",
                    "dot/close",
                ],
            ),
        };
        json!({"protocol_version": PROTOCOL_VERSION, "mode":mode, "capabilities":capabilities})
    }
}

struct Session {
    mode: Mode,
    directory: OnceCell<Directory>,
    initialized: bool,
    view: Option<View>,
}

impl Session {
    async fn request(&mut self, method: &str, params: &Value) -> Result<Value, Failure> {
        if method == "initialize" {
            if params["protocol_version"].as_u64() != Some(PROTOCOL_VERSION) {
                return Err((-32602, "Unsupported protocol_version"));
            }
            self.initialized = true;
            return Ok(self.mode.handshake());
        }
        match (self.mode, method) {
            (Mode::Directory | Mode::ReadOnly, "dot/list")
            | (Mode::ReadOnly, "dot/open" | "dot/snapshot" | "dot/history" | "dot/close") => {}
            _ => return Err(UNKNOWN),
        }
        if !self.initialized {
            return Err((-32002, "Not initialized"));
        }
        if method == "dot/list" {
            let directory = self
                .directory
                .get_or_try_init(Directory::start)
                .await
                .map_err(failure)?;
            return Ok(json!({"items":directory.list().await.map_err(failure)?}));
        }
        if method == "dot/open" {
            let target = match (params.get("primary"), params.get("dot_id")) {
                (Some(Value::Bool(true)), None) => None,
                (None, Some(Value::String(id))) if !id.trim().is_empty() => Some(id.as_str()),
                _ => return Err((-32602, "Expected primary=true or dot_id")),
            };
            if self.view.is_some() {
                return Err((-32022, "Close the active view first"));
            }
            let directory = self
                .directory
                .get_or_try_init(Directory::start)
                .await
                .map_err(failure)?;
            let view = directory.open(target).await.map_err(failure)?;
            let initial = view.initial();
            self.view = Some(view);
            return Ok(initial);
        }
        let view = self.view.as_mut().ok_or(STALE)?;
        if params["view_id"] != view.id().to_string() {
            return Err(STALE);
        }
        match method {
            "dot/close" => {
                self.view = None;
                Ok(json!({"view_id":params["view_id"],"closed":true}))
            }
            "dot/snapshot" => view.current().await.map_err(failure),
            "dot/history" => view.history().await.map_err(failure),
            _ => Err(UNKNOWN),
        }
    }

    async fn respond(&mut self, line: &[u8]) -> Option<Value> {
        let Ok(request) = serde_json::from_slice::<Value>(line) else {
            return Some(error(&Value::Null, (-32700, "Parse error")));
        };
        let Some(method) = request["method"]
            .as_str()
            .filter(|_| request["jsonrpc"] == "2.0")
        else {
            return Some(error(&Value::Null, (-32600, "Invalid Request")));
        };
        let id = request.get("id")?;
        if !(id.is_string() || id.is_i64() || id.is_null()) {
            return Some(error(&Value::Null, (-32600, "Invalid Request")));
        }
        Some(match self.request(method, &request["params"]).await {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err(reason) => error(id, reason),
        })
    }
}

fn write_frame(output: &mut impl Write, frame: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *output, frame)?;
    output.write_all(b"\n")?;
    output.flush()
}

async fn serve(
    session: &mut Session,
    mut input: impl AsyncBufRead + Unpin,
    mut output: impl Write,
) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        // Both read_until and channel receives retain partial input on cancellation.
        tokio::select! {
            read = input.read_until(b'\n', &mut line) => {
                if read? == 0 { return Ok(()); }
                if let Some(response) = session.respond(&line).await {
                    write_frame(&mut output, &response)?;
                }
                line.clear();
            }
            incoming = async {
                match session.view.as_mut() {
                    Some(view) => view.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(view) = session.view.as_mut() else { continue };
                let events = match incoming {
                    Some(batch) => view.apply(batch).await,
                    None => Err(DirectoryError::SubscriptionFailed),
                };
                match events {
                    Ok(frames) => for frame in frames { write_frame(&mut output, &frame)?; },
                    Err(reason) => {
                        let (code, message) = failure(reason);
                        write_frame(&mut output, &json!({"jsonrpc":"2.0","method":"dot/close",
                            "params":{"view_id":view.id(),"error":{"code":code,"message":message}}}))?;
                        session.view = None;
                    }
                }
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mode = match (args.next(), args.next()) {
        (None, None) => Mode::Offline,
        (Some(arg), None) if arg == "--directory" => Mode::Directory,
        (Some(arg), None) if arg == "--read-only" => Mode::ReadOnly,
        _ => {
            return Err(io::Error::other(
                "Usage: dot-native [--directory | --read-only]",
            ));
        }
    };
    let mut session = Session {
        mode,
        directory: OnceCell::new(),
        initialized: false,
        view: None,
    };
    let result = serve(
        &mut session,
        BufReader::new(tokio::io::stdin()),
        io::stdout().lock(),
    )
    .await;
    drop(session.view);
    if let Some(directory) = session.directory.into_inner() {
        directory.shutdown().await?;
    }
    result
}
