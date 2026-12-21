//! Standalone Dot stdio endpoint. The handshake needs no TUI, account or network.

use serde_json::Value;
use serde_json::json;
use std::io;
use std::io::BufRead;
use std::io::Write;

const PROTOCOL_VERSION: u64 = 1;

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn respond(line: &[u8]) -> Option<Value> {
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
    if request["method"] != "initialize" {
        return Some(error(id, -32601, "Method not found"));
    }
    if request["params"]["protocol_version"].as_u64() != Some(PROTOCOL_VERSION) {
        return Some(error(id, -32602, "Unsupported protocol_version"));
    }
    Some(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "protocol_version": PROTOCOL_VERSION,
            "mode": "offline",
            "capabilities": []
        }
    }))
}

fn serve(mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? != 0 {
        if let Some(response) = respond(&line) {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
        line.clear();
    }
    Ok(())
}

fn main() -> io::Result<()> {
    serve(io::stdin().lock(), io::stdout().lock())
}
