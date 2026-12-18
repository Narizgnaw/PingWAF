"""HTTP clients for the PingWAF control plane and data plane (stdlib only)."""

from __future__ import annotations

import http.client
import json
import socket
import ssl
import urllib.error
import urllib.parse
import urllib.request

from common import AssertionFailure, short


class ConnectionFailure(Exception):
    """The TCP/TLS connection could not be established or was cut."""


class HttpResponse:
    def __init__(self, status: int, headers: dict, body: bytes):
        self.status = status
        self.headers = headers
        self.body = body
        try:
            self.text = body.decode("utf-8")
        except UnicodeDecodeError:
            self.text = body.decode("utf-8", errors="replace")
        self.json = None
        if body:
            try:
                self.json = json.loads(self.text)
            except (ValueError, TypeError):
                self.json = None

    def header(self, name: str):
        return self.headers.get(name.lower())

    def describe(self, limit: int = 500) -> str:
        return f"HTTP {self.status} body={short(self.text, limit)}"


class ApiClient:
    """REST client for the PingWAF control plane under ``/api/v1``."""

    def __init__(self, base_url: str, timeout: float = 15.0):
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout
        self.token = None
        self.email = None
        self.password = None
        self._ssl = ssl._create_unverified_context()
        # Ignore any HTTP(S)_PROXY variables: every request targets the local
        # control plane / data plane under test.
        self._opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=self._ssl),
        )
        parsed = urllib.parse.urlsplit(self.base_url)
        if parsed.scheme not in ("http", "https"):
            raise ValueError(f"unsupported base_url scheme: {base_url}")

    def _url(self, path: str) -> str:
        if path.startswith("http://") or path.startswith("https://"):
            return path
        if not path.startswith("/"):
            path = "/" + path
        if path.startswith("/api/") or path.startswith("/healthz"):
            return self.base_url + path
        return self.base_url + "/api/v1" + path

    def request(self, method: str, path: str, body=None, headers=None, timeout=None) -> HttpResponse:
        data = None
        request_headers = {"Accept": "application/json"}
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            request_headers["Content-Type"] = "application/json"
        if self.token:
            request_headers["Authorization"] = f"Bearer {self.token}"
        if headers:
            request_headers.update(headers)
        req = urllib.request.Request(
            self._url(path),
            data=data,
            method=method.upper(),
            headers=request_headers,
        )
        try:
            with self._opener.open(req, timeout=timeout or self.timeout) as resp:
                raw = resp.read()
                return HttpResponse(resp.status, _headers_dict(resp.headers), raw)
        except urllib.error.HTTPError as exc:
            raw = exc.read()
            return HttpResponse(exc.code, _headers_dict(exc.headers), raw)
        except (urllib.error.URLError, ConnectionError, socket.timeout, TimeoutError, OSError) as exc:
            reason = getattr(exc, "reason", exc)
            raise ConnectionFailure(f"{method.upper()} {path}: {reason}") from exc

    def login(self, email: str, password: str) -> dict:
        self.email = email
        self.password = password
        resp = self.request(
            "POST",
            "/auth/login",
            {"email": email, "password": password},
        )
        if resp.status != 200 or not isinstance(resp.json, dict):
            raise AssertionFailure(
                f"POST /api/v1/auth/login failed: {resp.describe()}"
            )
        payload = resp.json
        token = payload.get("access_token")
        if not token:
            raise AssertionFailure(
                f"POST /api/v1/auth/login returned no access_token: {resp.describe()}"
            )
        self.token = token
        user = payload.get("user") or {}
        if user.get("must_change_password"):
            # Freshly seeded admin accounts must rotate the password before
            # the rest of the API accepts the session. The throwaway password
            # stays in memory only.
            new_password = self.password + "-rotated"
            change = self.request(
                "PUT",
                "/auth/password",
                {"current_password": self.password, "new_password": new_password},
            )
            if change.status not in (200, 204):
                raise AssertionFailure(
                    "PUT /api/v1/auth/password failed while clearing "
                    f"must_change_password: {change.describe()}"
                )
            self.password = new_password
            resp = self.request(
                "POST",
                "/auth/login",
                {"email": email, "password": new_password},
            )
            if resp.status != 200 or not isinstance(resp.json, dict):
                raise AssertionFailure(
                    f"re-login after password rotation failed: {resp.describe()}"
                )
            self.token = resp.json.get("access_token")
            if not self.token:
                raise AssertionFailure(
                    f"re-login returned no access_token: {resp.describe()}"
                )
            payload = resp.json
        return payload


def _headers_dict(headers) -> dict:
    out = {}
    if headers is None:
        return out
    for name, value in headers.items():
        key = name.lower()
        out[key] = f"{out[key]}, {value}" if key in out else value
    return out


def raw_http_request(
    address,
    host_header: str,
    method: str = "GET",
    path: str = "/",
    headers=None,
    timeout: float = 5.0,
    tls: bool = False,
    body: bytes = b"",
    sni: str | None = None,
) -> HttpResponse:
    """Send one HTTP request through the data plane.

    ``address`` is ``(host, port)``; ``host_header`` is the HTTP Host header
    (which selects the virtual site), independent of the TCP destination.
    """
    if isinstance(address, str):
        host, _, port_text = address.rpartition(":")
        if not host:
            host = "127.0.0.1"
        address = (host, int(port_text))
    host, port = address
    conn = None
    try:
        if tls:
            ctx = ssl._create_unverified_context()
            conn = http.client.HTTPSConnection(host, port, timeout=timeout, context=ctx)
        else:
            conn = http.client.HTTPConnection(host, port, timeout=timeout)
        conn.putrequest(method.upper(), path, skip_host=True, skip_accept_encoding=True)
        conn.putheader("Host", host_header)
        for name, value in (headers or {}).items():
            conn.putheader(name, value)
        if body:
            conn.putheader("Content-Length", str(len(body)))
        elif method.upper() in ("POST", "PUT", "PATCH"):
            conn.putheader("Content-Length", "0")
        conn.putheader("Connection", "close")
        conn.endheaders(body if body else None)
        resp = conn.getresponse()
        raw = resp.read()
        return HttpResponse(resp.status, _headers_dict(resp.headers), raw)
    except (ConnectionError, socket.timeout, TimeoutError, OSError, http.client.HTTPException) as exc:
        raise ConnectionFailure(
            f"{method.upper()} {path} via {host}:{port} Host={host_header}: {exc}"
        ) from exc
    finally:
        if conn is not None:
            try:
                conn.close()
            except Exception:
                pass
