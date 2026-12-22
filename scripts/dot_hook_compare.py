"""Compare two macOS Codex CLIs using a synthetic Dot and loopback-only PTYs."""

import base64
import collections
import datetime
import hashlib
import http.server
import io
import json
import re
import select
import socket
import subprocess as sp
import sys
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path
from time import monotonic as now

import pexpect
import pyte

profile = '(version 1)(allow default)(deny network*)(allow network-outbound (remote ip "localhost:*"))'

room = "00000000-0000-4000-b000-000000000001"
entry = {
    "id": "dot",
    "display_name": "N1aExample",
    "messaging_room_id": room,
    "is_primary": True,
    "status": "active",
}
prefix = "/messaging/rooms/" + room
calls = collections.Counter()
live = threading.Event()
connected = threading.Event()
sockets = []
history = []
posted = []
uploads = []
release_ack = threading.Event()
colors = {"red": (255, 0, 0), "blue": (0, 0, 255)}


def message(n, text):
    at = f"2026-01-01T09:00:0{n}Z"
    return {
        "id": f"m{n}",
        "role": "user",
        "account_user_id": "member",
        "created_at": at,
        "updated_at": at,
        "content": {"text": text},
    }


m2 = message(2, "MISSED-2")
m3 = message(3, "DELIVERED-3")
m4 = message(4, "RECONNECT-4")


def send_ws(conn, payload):
    raw = json.dumps([payload]).encode()
    size = bytes([len(raw)]) if len(raw) < 126 else b"~" + len(raw).to_bytes(2, "big")
    conn.sendall(bytes([129]) + size + raw)


topic = "calpico-chatgpt-messaging"
subscribed = {"id": 2, "reply": {"topic_id": topic, "last_offset": "base"}}


class Mock(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.respond()

    def do_POST(self):
        self.respond()

    def respond(self):
        path = urllib.parse.urlsplit(self.path).path.removeprefix("/backend-api")
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        calls[(self.command, path)] += 1
        if path == "/socket":
            key = (
                self.headers["Sec-WebSocket-Key"]
                + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            ).encode()
            self.protocol_version = "HTTP/1.1"
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header(
                "Sec-WebSocket-Accept",
                base64.b64encode(hashlib.sha1(key).digest()).decode(),
            )
            self.end_headers()
            self.connection.settimeout(30)
            try:
                if self.connection.recv(4096):
                    sockets.append(self.connection)
                    if len(sockets) == 2:
                        send_ws(self.connection, subscribed)
                    connected.set()
                while self.connection.recv(4096):
                    pass
            except OSError:
                pass
            self.close_connection = True
            return
        if path == "/api/codex/accounts/check":
            path = "/wham/accounts/check"
        data = {
            "/wham/accounts/check": {
                "accounts": [
                    {
                        "id": "account",
                        "structure": "personal",
                        "workspace_backend_origin": "https://chatgpt.com",
                        "account_routing_override": "NO_CONSTRAINT",
                    }
                ]
            },
            "/tbo/primary": {"profile": entry},
            "/tbo": {"items": [entry]},
            "/celsius/ws/user": {
                "websocket_url": base.replace("http:", "ws:") + "/socket"
            },
            prefix: {
                "id": room,
                "aeon_id": "dot",
                "membership_status": "active",
                "members": [
                    {"account_user_id": "viewer"},
                    {"aeon_id": "dot", "account_user_id": "member"},
                ],
            },
            prefix + "/messages": {
                "items": [
                    {
                        "id": "m1",
                        "role": "user",
                        "account_user_id": "member",
                        "created_at": "2026-01-01T09:00:00Z",
                        "content": {"text": "N1A-MOCK-ROOM"},
                    }
                ]
            },
            prefix + "/read": {},
            "/models": {"models": []},
        }.get(path)
        if path == prefix + "/files" and self.command == "POST":
            from email.parser import BytesParser
            from email.policy import default

            header = f"Content-Type: {self.headers['Content-Type']}\r\n\r\n".encode()
            (part,) = BytesParser(policy=default).parsebytes(header + body).iter_parts()
            uploads.append(
                (
                    part.get_filename(),
                    part.get_content_type(),
                    part.get_payload(decode=True),
                )
            )
            if part.get_filename() == "blue 2.jpeg" and len(uploads) == 5:
                assert release_ack.wait(10)
            if part.get_filename() != "reject.png" or len(uploads) == 7:
                data = {"id": f"upload-{len(uploads)}"}
        elif path.startswith(prefix + "/files/"):
            key = path.split("/")[-1]
            data = {
                "id": key,
                "name": key + ".png",
                "mime_type": {"note": "text/plain", "blue": "image/jpeg"}.get(
                    key, "image/png"
                ),
                "download_url": "/estuary/content?id=" + key,
            }
        elif path == "/estuary/content":
            from PIL import Image

            key = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query)["id"][0]
            if key == "late":
                # The control request must finish on park before the GET completes.
                release_ack.wait(8)
                return
            out = io.BytesIO()
            Image.new("RGB", (480, 240), colors[key]).save(
                out, "JPEG" if key == "blue" else "PNG"
            )
            data = out.getvalue()
        elif path == prefix + "/messages" and self.command == "POST":
            request = json.loads(body)
            posted.append(request)
            # m7 is the intervening Dot reply.
            message_id = (5, 6, 8, 9)[len(posted) - 1]
            data = message(message_id, request["content"]["text"])
            data.update(account_user_id="viewer", request_id=request["request_id"])
            if request["content"]["attachments"]:
                data["content"]["attachments"] = request["content"]["attachments"]
            if "reply_to" in request:
                data["reply_to"] = request["reply_to"]
                data["reply_root_message_id"] = "m5"
            if len(posted) == 4 and not uploads:
                # Mismatched acknowledgement, and the read replica has no
                # corresponding row yet. A late live echo follows recovery.
                data["request_id"] = "wrong-request"
            if len(posted) == 2 and not uploads:
                # Hold the POST response until the live echo can be observed.
                push_row(data)
                if not release_ack.wait(8):
                    return
        elif path == prefix + "/messages":
            params = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query)
            history.append(params)
            if live.is_set():
                if "after" in params:
                    data["items"] = []
                rows = [m2, m3]
                if len(sockets) == 2:
                    rows.append(m4)
                after = params.get("after", [""])[0]
                data["items"].extend(m for m in rows if m["id"] > after)
        binary = isinstance(data, bytes)
        b = data if binary else json.dumps(data or {}).encode()
        self.send_response(200 if data is not None else 404)
        self.send_header(
            "Content-Type",
            ("image/jpeg" if key == "blue" else "image/png")
            if binary
            else "application/json",
        )
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        try:
            self.wfile.write(b)
        except OSError:
            pass


def procs(pid):
    tree = {}
    for row in sp.check_output(
        ["/bin/ps", "-axo", "pid=,ppid=,comm="], text=True
    ).splitlines():
        a, b, c = row.split(None, 2)
        tree.setdefault(int(b), []).append((int(a), Path(c).name))

    def walk(p):
        for a, c in tree.get(p, []):
            yield c
            yield from walk(a)

    return sorted(walk(pid))


def push_row(row):
    send_ws(
        sockets[-1],
        {
            "topic_id": topic,
            "payload": {
                "type": "calpico-message-add",
                "payload": {"room_id": room, "message": row},
            },
        },
    )


def run(
    exe,
    enabled=False,
    control=False,
    sending=False,
    images=False,
    upload=False,
    primary=False,
):
    posted.clear()
    uploads.clear()
    release_ack.clear()
    live.clear()
    connected.clear()
    history.clear()
    sockets.clear()
    with (
        tempfile.TemporaryDirectory() as td,
        socket.socket(socket.AF_UNIX) as listener,
        socket.socket(socket.AF_UNIX) as controller,
    ):
        path = str(Path(td).resolve() / "hook.sock")
        listener.bind(path)
        listener.listen(1)
        listener.settimeout(2)
        control_path = str(Path(td).resolve() / "ctrl.sock")
        controller.bind(control_path)
        controller.listen(1)
        controller.settimeout(3)
        sandbox = [
            "/usr/bin/sandbox-exec",
            "-p",
            profile
            + f'(allow network-outbound (remote unix-socket (literal "{path}")))'
            + f'(allow network-outbound (remote unix-socket (literal "{control_path}")))',
        ]
        work = Path(td) / "work"
        work.mkdir()
        home = Path(td).resolve() / "home"
        home.mkdir()
        env = {
            "HOME": td,
            "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
            "TMPDIR": td + "/",
            "CODEX_HOME": str(home),
            "TERM": "xterm-256color",
            "LANG": "en_US.UTF-8",
            "XDG_CACHE_HOME": td,
        }

        if control:
            env["CODEX_DOT_CONTROL_SOCKET"] = control_path
        if sending:
            env["CODEX_DOT_ALLOW_SEND"] = "1"
        if images:
            directory = Path(td).resolve() / "dot images"
            directory.mkdir()
            if enabled:
                env["CODEX_DOT_IMAGE_DIR"] = str(directory)
        if enabled:
            env["CODEX_DOT_HOOK_SOCKET"] = path

        def b64(o):
            return base64.urlsafe_b64encode(json.dumps(o).encode()).decode().rstrip("=")

        token = (
            "e30."
            + b64(
                {
                    "exp": int(time.time()) + 3600,
                    "https://api.openai.com/auth": {
                        "chatgpt_account_id": "account",
                        "chatgpt_user_id": "viewer",
                        "chatgpt_account_user_id": "membership",
                        "chatgpt_plan_type": "plus",
                    },
                }
            )
            + ".c2ln"
        )
        (home / "auth.json").write_text(
            json.dumps(
                {
                    "auth_mode": "chatgpt",
                    "tokens": {
                        "id_token": token,
                        "access_token": token,
                        "refresh_token": "fixture",
                        "account_id": "account",
                    },
                    "last_refresh": datetime.datetime.now(datetime.UTC).isoformat(),
                }
            )
        )
        (home / "config.toml").write_text(f'''chatgpt_base_url = "{base}/backend-api"
cli_auth_credentials_store = "file"
check_for_update_on_startup = false
suppress_unstable_features_warning = true
[features]
tui_dots = true
[projects."{work}"]
trust_level = "trusted"
[tui]
screen_reader_detection_done = true
''')
        calls.clear()
        out = sp.check_output(
            sandbox + [exe, "--version"], env=env, cwd=work, text=True, timeout=15
        ).strip()
        print(Path(exe).name, out, flush=True)
        with sp.Popen(
            sandbox + [exe, "app-server", "--listen", "stdio://"],
            env=env,
            cwd=work,
            text=True,
            stdin=sp.PIPE,
            stdout=sp.PIPE,
            stderr=sp.DEVNULL,
        ) as a:
            try:
                print(
                    json.dumps(
                        {
                            "id": 11,
                            "method": "initialize",
                            "params": {
                                "clientInfo": {"name": "local_test", "version": "1"}
                            },
                        }
                    ),
                    file=a.stdin,
                    flush=True,
                )
                assert select.select([a.stdout], [], [], 12)[0]
                answer = json.loads(a.stdout.readline())
                assert (
                    answer["id"] == 11
                    and answer["result"]["codexHome"] == str(home)
                    and "capabilities" not in answer["result"]
                ), answer
                appchildren = procs(a.pid)
                print('{"method":"initialized"}', file=a.stdin, flush=True)
                a.stdin.close()
                assert a.wait(8) == 0
            finally:
                if a.poll() is None:
                    a.kill()
        assert not select.select([listener, controller], [], [], 0)[0]
        if primary:
            env["CODEX_DOT_OPEN_PRIMARY"] = "1"
        p = pexpect.spawn(
            sandbox[0],
            sandbox[1:] + [exe, "--no-daemon", "--no-alt-screen"],
            env=env,
            cwd=work,
            dimensions=(34, 120),
            encoding="utf8",
            codec_errors="replace",
        )
        s = pyte.Screen(120, 34)
        st = pyte.Stream(s)

        def read(sec):
            end = now() + sec
            while now() < end:
                try:
                    raw = p.read_nonblocking(65536, 0.10)
                except pexpect.TIMEOUT:
                    continue
                if "\x1b[6n" in raw:
                    p.send("\x1b[1;1R")
                if "\x1b[c" in raw:
                    p.send("\x1b[?1;2c")
                assert "dot.snapshot" not in raw and "dot.inactive" not in raw
                st.feed(raw)

        def wait_for_screen(marker):
            deadline = now() + 6
            while marker not in " ".join(s.display):
                assert now() < deadline, ("missing screen marker", marker)
                read(0.1)

        def check_transcript(count):
            markers = ["N1A-MOCK-ROOM", "MISSED-2", "DELIVERED-3", "RECONNECT-4"]
            found = re.findall("|".join(map(re.escape, markers)), " ".join(s.display))
            assert found == markers[:count], found

        channel = None
        replies = None
        serial = 0

        def query(method="room.current", *, call_id=None, **kwargs):
            nonlocal serial
            serial += 1
            request = dict(id=call_id or str(serial), method=method, **kwargs)
            channel.sendall(json.dumps(request).encode() + b"\n")
            if upload:
                # Keep the PTY draining while the TUI paints upload progress.
                deadline = now() + channel.gettimeout()
                while not select.select([channel], [], [], 0)[0]:
                    assert now() < deadline, method
                    read(0.05)
            response = json.loads(replies.readline())
            assert response.pop("id") == request["id"]
            return response

        empty = {"result": {"room": None}}
        try:
            # The composer can paint before the embedded coding thread starts.
            if primary:
                wait_for_screen("N1A-MOCK-ROOM")
                read(0.5)
            else:
                wait_for_screen("for shortcuts")
                read(5)
            if control:
                channel, _ = controller.accept()
                channel.settimeout(2)
                replies = channel.makefile("rb", buffering=0)
                assert query() == {"error": "not_initialized"}
                capabilities = ["room.current"]
                if images:
                    capabilities.append("image.download")
                if sending:
                    capabilities.extend(
                        [
                            "message.send",
                            "message.send.reply_to",
                            "message.send.image",
                            "message.send.paste",
                        ]
                    )
                assert query("initialize", version=1) == {
                    "error": "unsupported_version"
                }
                assert query("initialize", version=2) == {
                    "result": {"version": 2, "capabilities": capabilities}
                }
                if not primary:
                    assert query() == empty
            if not primary:
                p.sendcontrol("u")
                read(0.25)
                p.send("/dot")
                read(0.5)
                wait_for_screen("open your Dot")
                assert not select.select([listener], [], [], 0)[0], (
                    "connected before /dot"
                )
                p.send("\r")
                read(3)
            wait_for_screen("N1A-MOCK-ROOM")
            check_transcript(1)
            assert connected.is_set()
            if control:
                selected = query()
                identity = selected["result"]["room"]
                assert set(identity) == {"dot_id", "room_id", "generation"}
                assert identity["dot_id"] == "dot" and identity["room_id"] == room
                assert identity["generation"]
                assert query(call_id="x" * 8192) == selected
                for method in ["send", "dot.open", "room.switch"]:
                    assert query(method, text="forbidden") == {
                        "error": "unknown_method"
                    }
                target = {"room_id": room, "generation": identity["generation"]}
                if not sending:
                    for method in ("message.send", "message.send.paste"):
                        assert query(method, **target, text="forbidden") == {
                            "error": "unknown_method"
                        }
                assert query() == selected
                if not images:
                    assert query("image.download", **target, file_id="red") == {
                        "error": "unknown_method"
                    }
            if enabled:
                conn, _ = listener.accept()
                conn.settimeout(2)
                stream = conn.makefile("rb")
                sequence = 0
                generation = None
                is_parked = False

                def receive():
                    nonlocal sequence, generation, is_parked
                    event = json.loads(stream.readline())
                    assert event["version"] == 2 and event["sequence"] > sequence
                    sequence = event["sequence"]
                    source = event["origin"]["source"]
                    if generation is None:
                        assert source == "open" and event["generation"]
                        generation = event["generation"]
                    assert event["generation"] == generation, event
                    if is_parked:
                        assert source in ("resume", "closed"), event
                    if source in ("parked", "closed"):
                        assert event["event"] == "dot.inactive"
                        assert "room_id" not in event and "messages" not in event
                    else:
                        assert event["event"] == "dot.snapshot"
                        assert event["dot_id"] == "dot" and event["room_id"] == room
                    is_parked = source == "parked"
                    return event

                def until(source):
                    for _ in range(24):
                        event = receive()
                        if event["origin"]["source"] == source:
                            return event
                    raise AssertionError(source)

                first = until("open")
                assert sequence == 1
                if control:
                    assert first["generation"] == identity["generation"]
                assert [m["text"] for m in first["messages"]] == ["N1A-MOCK-ROOM"], (
                    first
                )
            # Separate the initial retry tick from the subscription snapshot.
            send_ws(sockets[0], subscribed)
            read(0.75)
            if images or upload:
                assert "dot-native" not in appchildren + procs(p.pid)
            if upload:
                from PIL import Image

                with conn, stream:
                    red, blue = work / "red 1.png", work / "blue 2.jpeg"
                    for path, color in [(red, "red"), (blue, "blue")]:
                        Image.new("RGB", (480, 240), colors[color]).save(path)
                    assert query(
                        "message.send",
                        **target,
                        text="never send",
                        images=[str(red), ""],
                    ) == {"error": "invalid_params"}
                    for n, (paths, caption) in enumerate(
                        [
                            ([red], None),
                            ([blue], "  [Image #1]\n原文  "),
                            ([blue, red], "蓝、红" * 500),
                        ],
                        1,
                    ):
                        start = len(uploads)
                        params = {} if caption is None else {"text": caption}
                        result = query(
                            "message.send",
                            **target,
                            images=list(map(str, paths)),
                            **params,
                        )
                        request_id = result["result"]["request_id"]
                        for _ in range(80):
                            if len(posted) >= n:
                                break
                            read(0.1)
                        assert len(posted) == n
                        ids = []
                        for path, (name, mime, payload) in zip(
                            paths, uploads[start:], strict=True
                        ):
                            assert (name, mime) == (
                                path.name,
                                "image/" + path.suffix[1:],
                            )
                            color = colors["red" if path == red else "blue"]
                            with Image.open(io.BytesIO(payload)) as im:
                                assert im.size == (480, 240)
                                assert (
                                    max(
                                        abs(a - b)
                                        for a, b in zip(im.getpixel((40, 40)), color)
                                    )
                                    <= 2
                                )
                            ids.append(f"upload-{start + len(ids) + 1}")
                        assert posted[-1] == {
                            "request_id": request_id,
                            "idempotency_token": request_id,
                            "content": {
                                "text": caption or "",
                                "attachments": [
                                    {"type": "file", "file_id": fid} for fid in ids
                                ],
                            },
                        }
                        for _ in range(20):
                            event = receive()
                            assert not event["origin"].get("push_ids")
                            msg = event["messages"][-1]
                            if msg["request_id"] == request_id:
                                break
                        assert (
                            msg["author"] == "self" and msg["request_id"] == request_id
                        )
                        assert [f["id"] for f in msg["files"]] == ids
                    assert not list(Path(td).glob("codex-clipboard-*"))
                    reject = work / "reject.png"
                    assert query(
                        "message.send.paste", **target, images=[str(reject)]
                    ) == {"error": "image_unavailable"}
                    reject.write_bytes(red.read_bytes())
                    result = query(
                        "message.send.paste",
                        **target,
                        images=[str(blue), str(reject)],
                        text="keep both",
                    )
                    request_id = result["result"]["request_id"]
                    # Release the caller's paths and connection during upload.
                    blue.unlink()
                    reject.unlink()
                    replies.close()
                    channel.close()
                    release_ack.set()
                    wait_for_screen("Could not upload image 2")
                    assert len(posted) == 3
                    assert [item[0] for item in uploads[-2:]] == [
                        blue.name,
                        reject.name,
                    ]
                    p.send("\r")  # Submit the official restored draft.
                    for _ in range(80):
                        if len(posted) == 4:
                            break
                        read(0.1)
                    assert len(posted) == 4 and uploads[-1] == uploads[-2]
                    assert posted[-1]["request_id"] == request_id
                    assert posted[-1]["content"] == {
                        "text": "keep both",
                        "attachments": [
                            {"type": "file", "file_id": "upload-5"},
                            {"type": "file", "file_id": "upload-7"},
                        ],
                    }
                    read(0.5)
                    assert len(list(Path(td).glob("codex-clipboard-*"))) == 2
                    p.sendcontrol("c")
                    read(1)
                    p.send("/quit")
                    read(0.4)
                    p.send("\r")
                    p.expect(pexpect.EOF, timeout=15)
                    p.close()
                    assert p.exitstatus == 0
                    assert not list(Path(td).glob("codex-clipboard-*"))
                return
            if images:
                from PIL import Image

                for n, keys in [(2, ["red"]), (3, ["blue", "red", "note", "late"])]:
                    item = message(n, "" if n == 2 else "two")
                    item["content"]["attachments"] = [
                        {"type": "file", "file_id": key, "file": {"name": "same.png"}}
                        for key in keys
                    ]
                    push_row(item)
                    read(1)
                assert not any("/files/" in k[1] for k in calls) and not posted
                if not enabled:
                    return
                with conn, stream:
                    assert until("push")["origin"]["push_ids"] == ["m2"]
                    second = until("push")
                    assert second["origin"]["push_ids"] == ["m3"]
                    rows = second["messages"][-2:]
                    assert not rows[0]["text"] and rows[1]["text"] == "two"
                    assert [f["id"] for f in rows[1]["files"]] == keys

                    def fetch(key):
                        return query("image.download", **target, file_id=key)

                    assert query("image.download", **target) == {
                        "error": "invalid_params"
                    }
                    assert query(
                        "image.download",
                        room_id="other",
                        generation=target["generation"],
                        file_id="red",
                    ) == {"error": "stale_room"}
                    assert query(
                        "image.download",
                        room_id=room,
                        generation="00000000-0000-0000-0000-000000000000",
                        file_id="red",
                    ) == {"error": "stale_room"}
                    assert fetch("note") == {"error": "image_unavailable"}
                    assert calls["GET", "/estuary/content"] == 0
                    paths = []
                    for key in ("blue", "red"):
                        result = fetch(key)["result"]
                        path = Path(result["path"])
                        assert (
                            result["file_id"] == key
                            and path.is_absolute()
                            and path.parent == directory
                        )
                        with Image.open(path) as img:
                            assert img.format == (
                                "JPEG" if key == "blue" else "PNG"
                            ) and img.size == (480, 240)
                            assert (
                                max(
                                    abs(a - b)
                                    for a, b in zip(img.getpixel((40, 40)), colors[key])
                                )
                                <= 2
                            )
                        paths.append(path)
                    assert (
                        len(set(paths)) == 2 and calls["GET", "/estuary/content"] == 2
                    )
                    assert calls["GET", prefix + "/files/red"] == 1
                    directory.rename(directory.with_name("moved"))
                    assert fetch("red") == {"error": "write_failed"}
                    directory.with_name("moved").rename(directory)

                    def hold_download():
                        count = calls["GET", "/estuary/content"]
                        request = dict(
                            id="late", method="image.download", **target, file_id="late"
                        )
                        channel.sendall(json.dumps(request).encode() + b"\n")
                        for _ in range(20):
                            if calls["GET", "/estuary/content"] > count:
                                return
                            read(0.1)
                        raise AssertionError("missing image GET")

                    hold_download()
                    p.send("\x1f")
                    read(1.2)
                    until("parked")
                    assert json.loads(replies.readline()) == {
                        "id": "late",
                        "error": "stale_room",
                    }
                    assert query() == empty
                    assert fetch("red") == {"error": "stale_room"}
                    assert not list(directory.iterdir()) and not posted

                    p.send("\x1f")
                    read(2)
                    until("resume")
                    # A following command must not be lost to EOF detection.
                    req = dict(
                        id="one", method="image.download", **target, file_id="red"
                    )
                    channel.sendall(
                        json.dumps(req).encode()
                        + b'\n{"id":"two","method":"room.current"}\n'
                    )
                    saved = Path(json.loads(replies.readline())["result"]["path"])
                    assert saved.exists()
                    assert json.loads(replies.readline()) == {"id": "two", **selected}
                    hold_download()
                    replies.close()
                    channel.close()
                    read(1)
                    assert not list(directory.iterdir()) and not release_ack.is_set()
                return
            live.set()
            push_row(m3)
            read(4)
            assert any(q.get("after") == ["m1"] for q in history), history
            check_transcript(3)
            if enabled:
                assert until("subscribed")["origin"]["gap"]
                push = until("push")
                assert push["origin"]["push_ids"] == ["m3"]
                assert [m["id"] for m in push["messages"]] == ["m1", "m3"]
                event = until("reconcile")
                messages = event["messages"]
                assert [m["id"] for m in messages] == ["m1", "m2", "m3"], event
                assert [m["text"] for m in messages] == [
                    "N1A-MOCK-ROOM",
                    "MISSED-2",
                    "DELIVERED-3",
                ]
                assert all(m["author"] == "dot" for m in messages)
            # The second handshake has no recovered offsets. Let the TUI reconcile.
            sockets[0].shutdown(socket.SHUT_RDWR)
            read(8)
            assert len(sockets) == 2
            check_transcript(4)
            if enabled:
                until("disconnected")
                assert until("subscribed")["origin"]["gap"]
                event = until("reconcile")
                assert [m["id"] for m in event["messages"]] == ["m1", "m2", "m3", "m4"]
            p.send("\x1f")
            read(1)
            if control:
                assert query() == empty
            if sending:
                assert (
                    query("message.send", **target, text="parked")["error"]
                    == "stale_room"
                )
            if enabled:
                until("parked")
            p.send("\x1f")
            read(2)
            check_transcript(4)
            if control:
                assert query() == selected
            if enabled:
                until("resume")
            if sending:
                text = "/agents\n原文  with spaces "

                p.send("KEEP-DRAFT")
                read(0.6)
                assert query("message.send", **target, text=text) == {
                    "error": "draft_conflict"
                }
                assert "KEEP-DRAFT" in " ".join(s.display)
                p.sendcontrol("u")
                read(0.6)
                assert not posted

                def submit(index, body, **params):
                    # Reusing a correlation ID is still a new command.
                    result = query(
                        "message.send", call_id="call", **target, text=body, **params
                    )
                    request_id = result["result"]["request_id"]
                    deadline = now() + 5
                    while len(posted) < index and now() < deadline:
                        read(0.1)
                    wire = {
                        "content": {"text": body, "attachments": []},
                        "request_id": request_id,
                        "idempotency_token": request_id,
                    }
                    if "reply_to" in params:
                        wire["reply_to"] = {"message_id": params["reply_to"]}
                    assert len(posted) == index and posted[-1] == wire, posted
                    return request_id

                def check_echo(n, request_id):
                    read(0.6)
                    if enabled:
                        for _ in range(12):
                            event = receive()
                            assert not event["origin"].get("push_ids")
                            if event["messages"][-1]["id"] == f"m{n}":
                                break
                        assert [m["id"] for m in event["messages"]] == [
                            f"m{i}" for i in range(1, n + 1)
                        ]
                        row = event["messages"][-1]
                        assert (
                            row["author"] == "self" and row["request_id"] == request_id
                        )
                        assert row["text"] == posted[-1]["content"]["text"]
                        return row

                first_id = submit(1, text, metadata={"source": "local-only"})
                check_echo(5, first_id)
                second_id = submit(2, text)
                assert first_id != second_id
                check_echo(6, second_id)
                assert query() == selected
                release_ack.set()
                dot_reply = message(7, "DOT-REPLY")
                dot_reply.update(
                    reply_to={"message_id": "m5"}, reply_root_message_id="m5"
                )
                push_row(dot_reply)
                read(1)
                if enabled:
                    reply = until("push")
                    assert reply["origin"]["push_ids"] == ["m7"]
                    assert reply["messages"][-1]["author"] == "dot"
                    assert reply["messages"][-1]["request_id"] is None
                    assert [m["id"] for m in reply["messages"]] == [
                        f"m{i}" for i in range(1, 8)
                    ]
                assert query() == selected
                assert "DOT-REPLY" in " ".join(s.display)
                for bad in ("m5", "missing", "local:pending"):
                    assert query(
                        "message.send", **target, text="blocked", reply_to=bad
                    ) == {"error": "reply_unavailable"}
                quoted = check_echo(8, submit(3, "REPLY-TO-CHILD", reply_to="m7"))
                if enabled:
                    assert (quoted["reply_to"], quoted["reply_root"]) == ("m7", "m5")
                late_text = "LATE-REPLY"
                attempt = submit(4, late_text, reply_to="m7")
                wait_for_screen("Your message is back")
                assert query() == selected
                echo = message(9, late_text)
                echo.update(
                    account_user_id="viewer",
                    request_id=attempt,
                    reply_to={"message_id": "m7"},
                    reply_root_message_id="m5",
                )
                push_row(echo)
                check_echo(9, attempt)
                assert query() == selected and len(posted) == 4
                print("Verified queue IDs, nested reply and late self echo", flush=True)
            dotchildren = procs(p.pid)
            p.send("/agents")
            read(0.65)
            assert "/agents" in " ".join(s.display)
            p.send("\r")
            read(3)
            assert (
                "N1aExample" in " ".join(s.display)
                and "command center" in " ".join(s.display).lower()
            )
            agentchildren = procs(p.pid)
            p.send("\x1b")
            read(0.2)
            p.sendcontrol("c")
            read(1)
            if control:
                assert query() == empty
                print(
                    "H3a-1 verified handshake, room, park, resume and close", flush=True
                )
            if enabled:
                with conn, stream:
                    until("closed")
                    print(
                        "H2 verified push, reconcile, reconnect, park, resume and close"
                    )
        except Exception:
            print("\n".join(l.strip() for l in s.display if l.strip())[-950:])
            print(calls)
            raise
        finally:
            release_ack.set()
            if replies:
                replies.close()
            if channel:
                channel.close()
            if p.isalive():
                p.sendcontrol("c")
                time.sleep(0.35)
                p.sendcontrol("c")
                time.sleep(0.5)
            p.close(force=True)
            if sys.exc_info()[0] is None:
                assert not select.select([listener, controller], [], [], 0)[0]
                if images or upload:
                    assert calls["POST", prefix + "/files"] == (7 if upload else 0)
                    assert calls["POST", prefix + "/messages"] == (4 if upload else 0)
        # Plugin polling and account refresh counts vary with wall-clock timing.
        dot_calls = {
            k: v
            for k, v in calls.items()
            if k[1].startswith(("/messaging/", "/tbo", "/celsius/", "/socket"))
        }
        stats = (
            out,
            appchildren,
            dotchildren,
            agentchildren,
            dot_calls,
            history.copy(),
        )
        print("CLI, app-server, /dot and /agents:", stats, flush=True)
        assert calls["GET", "/socket"] == 2 and calls["POST", prefix + "/messages"] == (
            4 if sending else 0
        )
        assert "dot-native" not in appchildren + dotchildren + agentchildren
        return stats


if __name__ == "__main__":
    if (
        len(sys.argv) < 3
        or sys.argv[3:] not in ([], ["--images"], ["--upload"], ["--primary"])
        or not __debug__
    ):
        sys.exit(
            "Usage: python3 dot_hook_compare.py BASELINE CANDIDATE [--images|--upload|--primary]"
        )
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Mock) as server:
        base = "http://127.0.0.1:" + str(server.server_port)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            if sys.argv[3:] == ["--primary"]:
                run(
                    str(Path(sys.argv[2]).resolve()),
                    enabled=True,
                    control=True,
                    primary=True,
                )
                print("PRIMARY PASS: opened without typing /dot")
                sys.exit(0)
            if sys.argv[3:] == ["--upload"]:
                run(
                    str(Path(sys.argv[2]).resolve()),
                    enabled=True,
                    control=True,
                    sending=True,
                    upload=True,
                )
                print(
                    "UPLOAD PASS: paths, ordered pair, paste, draft retry and cleanup"
                )
                sys.exit(0)
            if sys.argv[3:]:
                run(str(Path(sys.argv[1]).resolve()), images=True)
                run(
                    str(Path(sys.argv[2]).resolve()),
                    enabled=True,
                    control=True,
                    images=True,
                )
                print(
                    "IMAGES PASS: on demand, original PNG/JPEG dimensions, metadata, failures and park"
                )
                sys.exit(0)
            baseline, candidate = (run(str(Path(e).resolve())) for e in sys.argv[1:])
            assert baseline == candidate
            for events, control in [(True, False), (False, True), (True, True)]:
                observed = run(
                    str(Path(sys.argv[2]).resolve()), enabled=events, control=control
                )
                assert observed == baseline, (events, control)
            print("MATCH")
            for events in [True, False]:
                run(
                    str(Path(sys.argv[2]).resolve()),
                    enabled=events,
                    control=True,
                    sending=True,
                )
        finally:
            server.shutdown()
