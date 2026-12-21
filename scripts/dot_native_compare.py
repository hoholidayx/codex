"""Compare two macOS Codex CLIs using a synthetic Dot and loopback-only PTYs."""

import base64
import collections
import datetime
import hashlib
import http.server
import json
import select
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
sandbox = ["/usr/bin/sandbox-exec", "-p", profile]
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


class Mock(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.respond()

    def do_POST(self):
        self.respond()

    def respond(self):
        path = urllib.parse.urlsplit(self.path).path.removeprefix("/backend-api")
        if self.headers.get("content-length"):
            self.rfile.read(int(self.headers["content-length"]))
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
            self.connection.settimeout(8)
            try:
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
        b = json.dumps(data or {}).encode()
        self.send_response(200 if data is not None else 404)
        self.send_header("Content-Type", "application/json")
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


def run(exe):
    with tempfile.TemporaryDirectory() as td:
        work = Path(td) / "work"
        work.mkdir()
        home = Path(td) / "home"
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
                assert '"protocol_version"' not in raw and "dot-native" not in raw
                st.feed(raw)

        try:
            read(3)
            p.sendcontrol("u")
            read(0.25)
            p.send("/dot")
            read(0.5)
            assert "open your Dot" in " ".join(s.display)
            p.send("\r")
            read(3)
            assert "N1A-MOCK-ROOM" in " ".join(s.display)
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
        except Exception:
            print("\n".join(l.strip() for l in s.display if l.strip())[-950:])
            print(calls)
            raise
        finally:
            if p.isalive():
                p.sendcontrol("c")
                time.sleep(0.35)
                p.sendcontrol("c")
                time.sleep(0.5)
            p.close(force=True)
        stats = (out, appchildren, dotchildren, agentchildren, calls.copy())
        print("CLI, app-server, /dot and /agents:", stats, flush=True)
        assert calls["GET", "/socket"] == 1 and calls["POST", prefix + "/messages"] == 0
        assert "dot-native" not in appchildren + dotchildren + agentchildren
        return stats


if __name__ == "__main__":
    if len(sys.argv) != 3 or not __debug__:
        sys.exit("Usage: python3 dot_native_compare.py BASELINE CANDIDATE")
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Mock) as server:
        base = "http://127.0.0.1:" + str(server.server_port)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            baseline, candidate = (run(str(Path(e).resolve())) for e in sys.argv[1:])
            assert baseline == candidate
            print("MATCH")
        finally:
            server.shutdown()
