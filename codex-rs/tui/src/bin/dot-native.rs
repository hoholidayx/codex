//! Standalone Dot stdio endpoint. The handshake needs no TUI, account or network.

use codex_tui::dot_native::Directory;
use codex_tui::dot_native::DirectoryError;
use serde_json::Value;
use serde_json::json;
use std::io;
use std::io::Write;
use tokio::io::AsyncBufRead;
use tokio::io::AsyncBufReadExt;
use tokio::io::BufReader;
use tokio::sync::OnceCell;

const PROTOCOL_VERSION: u64 = 1;

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[derive(Default)]
struct Session {
    directory: Option<OnceCell<Directory>>,
    initialized: bool,
}

async fn respond(session: &mut Session, line: &[u8]) -> Option<Value> {
    let Ok(request) = serde_json::from_slice::<Value>(line) else {
        return Some(error(&Value::Null, -32700, "Parse error"));
    };
    if request["jsonrpc"] != "2.0" || !request["method"].is_string() {
        return Some(error(&Value::Null, -32600, "Invalid Request"));
    }
    // Notifications have no id and must not generate a response.
    let id = request.get("id")?;
    if !(id.is_string() || id.is_i64() || id.is_null()) {
        return Some(error(&Value::Null, -32600, "Invalid Request"));
    }
    let result = match (request["method"].as_str(), &session.directory) {
        (Some("initialize"), directory) => {
            if request["params"]["protocol_version"].as_u64() != Some(PROTOCOL_VERSION) {
                return Some(error(id, -32602, "Unsupported protocol_version"));
            }
            session.initialized = true;
            let (mode, capabilities) = if directory.is_some() {
                ("directory", vec!["dot/list"])
            } else {
                ("offline", Vec::new())
            };
            json!({"protocol_version": PROTOCOL_VERSION, "mode": mode, "capabilities": capabilities})
        }
        (Some("dot/list"), Some(directory)) => {
            if !session.initialized {
                return Some(error(id, -32002, "Not initialized"));
            }
            let result = async {
                let service = directory.get_or_try_init(Directory::start).await?;
                service.list().await
            }
            .await;
            match result {
                Ok(items) => json!({"items": items}),
                Err(reason) => {
                    let (code, message) = match reason {
                        DirectoryError::Unavailable => (-32010, "Directory unavailable"),
                        DirectoryError::LoginRequired => (-32011, "ChatGPT login required"),
                        DirectoryError::IdentityMismatch => (-32012, "Account mismatch"),
                        DirectoryError::LoginExpired => (-32013, "Login expired"),
                        DirectoryError::CatalogFailed => (-32014, "Catalog request failed"),
                    };
                    return Some(error(id, code, message));
                }
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

async fn serve(
    session: &mut Session,
    mut input: impl AsyncBufRead + Unpin,
    mut output: impl Write,
) -> io::Result<()> {
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line).await? != 0 {
        if let Some(response) = respond(session, &line).await {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
        line.clear();
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut session = Session::default();
    match args.next() {
        None => {}
        Some(arg) if arg == "--directory" && args.next().is_none() => {
            session.directory = Some(OnceCell::new());
        }
        _ => return Err(io::Error::other("Usage: dot-native [--directory]")),
    }
    let result = serve(
        &mut session,
        BufReader::new(tokio::io::stdin()),
        io::stdout().lock(),
    )
    .await;
    if let Some(directory) = session.directory.and_then(OnceCell::into_inner) {
        directory.shutdown().await?;
    }
    result
}
