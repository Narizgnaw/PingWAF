"""Echo origins for the PingWAF port-sites E2E suite (stdlib only).

Starts five HTTP origins on 127.0.0.1:18101-18105. Each answers every method
and path with JSON describing what the origin received:

    {
      "backend": "backend-18101",
      "port": 18101,
      "host": "a.test",
      "method": "GET",
      "path": "/api/users",
      "raw_path": "/api/users?x=1",
      "query": "x=1",
      "headers": {"x-tenant": "b", ...},
      "body_len": 0
    }

The suite asserts on this body, which makes Host/header/path/rewrite/upstream
Host behaviour observable end to end through the real data plane.
"""

from __future__ import annotations

import json
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


DEFAULT_PORTS = (18101, 18102, 18103, 18104, 18105)


class _EchoHandler(BaseHTTPRequestHandler):
    server_version = "PingWAF-Echo/1.0"
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):  # keep test output clean
        return

    def _respond(self):
        parsed = urllib.parse.urlsplit(self.path)
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            length = 0
        body = self.rfile.read(length) if length > 0 else b""

        headers = {}
        for name, value in self.headers.items():
            key = name.lower()
            if key in headers:
                headers[key] = f"{headers[key]}, {value}"
            else:
                headers[key] = value

        payload = {
            "backend": self.server.backend_name,
            "port": self.server.server_address[1],
            "host": self.headers.get("Host"),
            "method": self.command,
            "path": parsed.path,
            "raw_path": self.path,
            "query": parsed.query,
            "headers": headers,
            "body_len": len(body),
        }
        data = json.dumps(payload, sort_keys=True).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("X-Echo-Backend", self.server.backend_name)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def do_GET(self):
        self._respond()

    def do_POST(self):
        self._respond()

    def do_PUT(self):
        self._respond()

    def do_PATCH(self):
        self._respond()

    def do_DELETE(self):
        self._respond()

    def do_HEAD(self):
        self._respond()

    def do_OPTIONS(self):
        self._respond()


class _EchoHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, address, handler, backend_name):
        self.backend_name = backend_name
        super().__init__(address, handler)


class EchoCluster:
    def __init__(self, ports=DEFAULT_PORTS):
        self.ports = tuple(ports)
        self._servers = {}
        self._threads = {}

    def start(self) -> None:
        for port in self.ports:
            name = f"backend-{port}"
            try:
                server = _EchoHTTPServer(("127.0.0.1", port), _EchoHandler, name)
            except OSError as exc:
                raise RuntimeError(
                    f"cannot bind echo backend {name} on 127.0.0.1:{port}: {exc}"
                ) from exc
            thread = threading.Thread(
                target=server.serve_forever,
                name=f"echo-{port}",
                daemon=True,
            )
            thread.start()
            self._servers[port] = server
            self._threads[port] = thread

    def stop(self) -> None:
        for server in list(self._servers.values()):
            try:
                server.shutdown()
                server.server_close()
            except Exception:
                pass
        for thread in list(self._threads.values()):
            thread.join(timeout=2)
        self._servers.clear()
        self._threads.clear()
