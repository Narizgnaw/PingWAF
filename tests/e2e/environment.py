"""Process, control-plane and data-plane helpers for the E2E suite."""

from __future__ import annotations

import os
import secrets
import shutil
import signal
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

from client import ApiClient, ConnectionFailure, HttpResponse, raw_http_request
from common import AssertionFailure, require, short, wait_until


def load_env_file(path: str) -> dict:
    values = {}
    with open(path, "r", encoding="utf-8") as handle:
        for raw in handle:
            line = raw.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            key, value = line.split("=", 1)
            value = value.strip()
            if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
                value = value[1:-1]
            values[key.strip()] = value
    return values


def extract_id(data, what: str) -> str:
    if isinstance(data, dict):
        if isinstance(data.get("id"), str):
            return data["id"]
        for key in ("item", "site", "virtual_site", "route", "pool", "rule", "ip_rule"):
            nested = data.get(key)
            if isinstance(nested, dict) and isinstance(nested.get("id"), str):
                return nested["id"]
    raise AssertionFailure(f"{what}: response has no id field: {short(data, 400)}")


def error_code(resp: HttpResponse) -> str:
    if isinstance(resp.json, dict):
        err = resp.json.get("error")
        if isinstance(err, dict):
            return err.get("code") or ""
        return resp.json.get("code") or ""
    return ""


class TestEnvironment:
    def __init__(self, args, env_file_values: dict):
        self.args = args
        self.env_file = env_file_values
        self.work_dir = None
        self.process = None
        self._pgid = None
        self._log_fh = None
        self.log_path = None
        self.base_url = args.base_url
        self.admin_port = args.admin_port
        self.grpc_port = args.grpc_port
        self.http_port = args.http_port
        self.https_port = args.https_port
        self.self_start = bool(args.binary)

        self.admin_email = (
            args.admin_email
            or env_file_values.get("PINGWAF_ADMIN_EMAIL")
            or os.environ.get("PINGWAF_ADMIN_EMAIL")
            or "admin@pingwaf.local"
        )
        self.admin_password = (
            args.admin_password
            or env_file_values.get("PINGWAF_ADMIN_PASSWORD")
            or os.environ.get("E2E_ADMIN_PASSWORD")
            or os.environ.get("PINGWAF_ADMIN_PASSWORD")
        )
        self.db_url = (
            args.db_url
            or env_file_values.get("PINGWAF_DB_URL")
            or os.environ.get("PINGWAF_DB_URL")
        )

        if self.self_start:
            if not self.db_url:
                raise RuntimeError(
                    "self-start mode needs --db-url (or PINGWAF_DB_URL / --env-file)"
                )
            if not self.admin_password:
                # Fresh databases accept this generated password for the seeded
                # admin account. Existing databases require the real password.
                self.admin_password = secrets.token_urlsafe(18) + "Aa1!"
            if not self.base_url:
                self.base_url = f"https://127.0.0.1:{self.admin_port}"
            self.default_http_port = self.http_port
            self.default_https_port = self.https_port
        else:
            if not self.base_url:
                self.base_url = "https://127.0.0.1:19080"
            if not self.admin_password:
                raise RuntimeError(
                    "external mode needs --admin-password, --env-file, or "
                    "E2E_ADMIN_PASSWORD / PINGWAF_ADMIN_PASSWORD"
                )
            parsed = urllib.parse.urlsplit(self.base_url)
            if parsed.port:
                self.admin_port = parsed.port
            self.default_http_port = 18080
            self.default_https_port = 18443

        if args.data_http:
            self.default_http_port = _parse_port(args.data_http)
        if args.data_https:
            self.default_https_port = _parse_port(args.data_https)

        self.api = ApiClient(self.base_url)
        self.tracked_sites = []
        self._feature_probe = None

    # ── process lifecycle ───────────────────────────────────────────────
    def start(self) -> None:
        if self.self_start:
            self._start_process()
        try:
            self.api.login(self.admin_email, self.admin_password)
        except ConnectionFailure as exc:
            raise RuntimeError(
                f"cannot reach control plane at {self.base_url}: {exc}"
            ) from exc

    def _start_process(self) -> None:
        binary = os.path.abspath(self.args.binary)
        if not os.path.isfile(binary):
            raise RuntimeError(f"pingwaf binary not found: {binary}")
        if self.work_dir is None:
            if self.args.work_dir:
                self.work_dir = os.path.abspath(self.args.work_dir)
                os.makedirs(self.work_dir, exist_ok=True)
            else:
                self.work_dir = tempfile.mkdtemp(prefix="pingwaf-e2e-")
        cache_dir = os.path.join(self.work_dir, "cache")
        log_dir = os.path.join(self.work_dir, "logs")
        data_dir = os.path.join(self.work_dir, "data")
        for path in (cache_dir, log_dir, data_dir):
            os.makedirs(path, exist_ok=True)
        self.log_path = os.path.join(log_dir, "pingwaf.log")

        env = {
            k: v
            for k, v in os.environ.items()
            if not k.startswith("PINGWAF_")
        }
        env.update(
            {
                "PINGWAF_DB_URL": self.db_url,
                "PINGWAF_ADMIN_EMAIL": self.admin_email,
                "PINGWAF_ADMIN_PASSWORD": self.admin_password,
                "PINGWAF_JWT_SECRET": secrets.token_hex(32),
                "PINGWAF_SECRET_KEY": secrets.token_hex(32),
                "PINGWAF_ALLOW_REGISTRATION": "false",
                "PINGWAF_ADMIN_ADDR": f"127.0.0.1:{self.admin_port}",
                "PINGWAF_GRPC_ADDR": f"127.0.0.1:{self.grpc_port}",
                "PINGWAF_LISTEN_HTTP_ADDR": f"127.0.0.1:{self.http_port}",
                "PINGWAF_LISTEN_HTTPS_ADDR": f"127.0.0.1:{self.https_port}",
                "PINGWAF_CACHE_DIR": cache_dir,
                "PINGWAF_TLS_ENABLED": "true",
                "PINGWAF_TLS_SANS": "localhost,127.0.0.1",
                "PINGWAF_MODE": "all-in-one",
                "PINGWAF_TUNNEL_ADDR": "",
                "RUST_LOG": os.environ.get("RUST_LOG", "info,sqlx=warn"),
            }
        )
        self._log_fh = open(self.log_path, "a", encoding="utf-8", buffering=1)
        cmd = [
            binary,
            "all-in-one",
            "--admin-addr",
            f"127.0.0.1:{self.admin_port}",
            "--grpc-addr",
            f"127.0.0.1:{self.grpc_port}",
            "--cache-dir",
            cache_dir,
            "--tls-enabled",
            "true",
            "--tls-sans",
            "localhost,127.0.0.1",
        ]
        self.process = subprocess.Popen(
            cmd,
            cwd=data_dir,
            env=env,
            stdout=self._log_fh,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        self._pgid = self.process.pid
        self._wait_healthz()
        # The control plane answers /healthz before the embedded data plane has
        # loaded its config and bound the listener ports. Wait briefly for the
        # data plane ports so baseline tests do not race startup.
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            if self.port_open(self.http_port, timeout=0.3) or self.port_open(
                self.https_port, timeout=0.3
            ):
                break
            if self.process.poll() is not None:
                break
            time.sleep(0.25)

    def _wait_healthz(self) -> None:
        url = f"http://127.0.0.1:{self.admin_port}/healthz"
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        deadline = time.monotonic() + 90
        last = None
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise RuntimeError(
                    f"pingwaf exited early with code {self.process.returncode}; "
                    f"log tail:\n{self.log_tail()}"
                )
            try:
                with opener.open(url, timeout=2) as resp:
                    if resp.status == 200:
                        return
                    last = f"healthz HTTP {resp.status}"
            except Exception as exc:  # noqa: BLE001 - startup polling
                last = f"{type(exc).__name__}: {exc}"
            time.sleep(0.5)
        raise RuntimeError(
            f"healthz {url} not ready within 90s ({last}); log tail:\n{self.log_tail()}"
        )

    def log_tail(self, lines: int = 40) -> str:
        if not self.log_path or not os.path.isfile(self.log_path):
            return "<no log file>"
        try:
            with open(self.log_path, "r", encoding="utf-8", errors="replace") as handle:
                content = handle.readlines()
            return "".join(content[-lines:]).rstrip()
        except OSError as exc:
            return f"<cannot read log: {exc}>"

    def stop(self) -> None:
        if self.process is not None:
            try:
                if self.process.poll() is None:
                    os.killpg(self._pgid, signal.SIGTERM)
                else:
                    # The original leader may have exited after a zero-downtime
                    # replacement; still clean any child left in the group.
                    try:
                        os.killpg(self._pgid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
            except ProcessLookupError:
                pass
            try:
                self.process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(self._pgid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            self.process = None
        if self._log_fh is not None:
            try:
                self._log_fh.close()
            except Exception:
                pass
            self._log_fh = None

    def cleanup(self) -> list:
        errors = []
        for site_id in reversed(self.tracked_sites):
            try:
                resp = self.api.request(
                    "DELETE", f"/sites/{site_id}", timeout=10
                )
                if resp.status not in (200, 202, 204, 404):
                    errors.append(
                        f"DELETE /api/v1/sites/{site_id}: {resp.describe(200)}"
                    )
            except Exception as exc:  # noqa: BLE001 - best-effort cleanup
                errors.append(f"DELETE /api/v1/sites/{site_id}: {exc}")
        self.tracked_sites.clear()
        return errors

    # ── API helpers ─────────────────────────────────────────────────────
    def expect_json(self, resp: HttpResponse, statuses, what: str):
        if resp.status not in statuses:
            raise AssertionFailure(
                f"{what}: expected HTTP {statuses}, got {resp.describe()}"
            )
        if resp.json is None:
            raise AssertionFailure(
                f"{what}: expected a JSON body, got {resp.describe()}"
            )
        return resp.json

    def list_sites(self) -> list:
        resp = self.api.request("GET", "/sites?page=1&page_size=200")
        data = self.expect_json(resp, (200,), "GET /api/v1/sites")
        if isinstance(data, dict):
            items = data.get("items")
        else:
            items = data
        if not isinstance(items, list):
            raise AssertionFailure(
                f"GET /api/v1/sites: response has no items list: {short(data)}"
            )
        return items

    def feature_probe(self):
        if self._feature_probe is not None:
            return self._feature_probe
        try:
            sites = self.list_sites()
        except AssertionFailure as exc:
            self._feature_probe = (False, str(exc))
            return self._feature_probe
        if not sites:
            self._feature_probe = (
                False,
                "GET /api/v1/sites returned no sites (expected default 80/443 "
                "system sites after the port-site migration)",
            )
            return self._feature_probe
        sample = sites[0]
        missing = [
            field
            for field in ("listen_addr", "listen_port", "protocol", "is_system")
            if field not in sample
        ]
        if missing:
            self._feature_probe = (
                False,
                "GET /api/v1/sites items lack new fields "
                f"{missing}; this build predates the port-site feature",
            )
            return self._feature_probe
        site_id = sample.get("id")
        resp = self.api.request("GET", f"/sites/{site_id}/virtual-sites")
        if resp.status == 404:
            message = ""
            if isinstance(resp.json, dict):
                err = resp.json.get("error") or {}
                message = err.get("message", "")
            if "no route matches" in message or not resp.json:
                self._feature_probe = (
                    False,
                    "GET /api/v1/sites/{id}/virtual-sites is not routed on "
                    "this build; the virtual-site API is missing",
                )
                return self._feature_probe
        if resp.status not in (200, 401, 403):
            self._feature_probe = (
                False,
                f"GET /api/v1/sites/{{id}}/virtual-sites returned an "
                f"unexpected {resp.describe(300)}",
            )
            return self._feature_probe
        self._feature_probe = (True, "port-site and virtual-site API detected")
        return self._feature_probe

    def require_feature(self) -> None:
        ok, reason = self.feature_probe()
        if not ok:
            raise AssertionFailure(
                "new port-site/virtual-site API is not available on this "
                f"build: {reason}"
            )

    def create_port_site(
        self,
        name: str,
        port: int,
        protocol: str = "http",
        listen_addr: str = "127.0.0.1",
        track: bool = True,
        **extra,
    ) -> dict:
        self.require_feature()
        payload = {
            "name": name,
            "listen_addr": listen_addr,
            "listen_port": port,
            "protocol": protocol,
            "target_tags": [],
            "status": "active",
            "unmatched_action": "not_found",
            "custom_response": {},
            "static_site": {},
            "socket_opts": {},
            "ip_acl_default": "allow",
        }
        payload.update(extra)
        resp = self.api.request("POST", "/sites", payload)
        data = self.expect_json(resp, (200, 201), f"POST /api/v1/sites ({name})")
        site_id = extract_id(data, f"POST /api/v1/sites ({name})")
        if track:
            self.tracked_sites.append(site_id)
        site = data
        if isinstance(data, dict) and isinstance(data.get("site"), dict):
            site = data["site"]
        if not isinstance(site, dict) or "id" not in site:
            site = dict(site) if isinstance(site, dict) else {}
            site["id"] = site_id
        return site

    def delete_site(self, site_id: str):
        resp = self.api.request("DELETE", f"/sites/{site_id}")
        if site_id in self.tracked_sites:
            self.tracked_sites.remove(site_id)
        return resp

    def update_site(self, site_id: str, payload: dict):
        self.require_feature()
        resp = self.api.request("PUT", f"/sites/{site_id}", payload)
        return self.expect_json(resp, (200,), f"PUT /api/v1/sites/{site_id}")

    def create_pool(self, site_id: str, name: str) -> str:
        resp = self.api.request(
            "POST",
            f"/sites/{site_id}/upstream-pools",
            {"name": name, "lb_algorithm": "round_robin"},
        )
        data = self.expect_json(
            resp,
            (200, 201),
            f"POST /api/v1/sites/{site_id}/upstream-pools ({name})",
        )
        return extract_id(data, f"create pool {name}")

    def create_upstream(self, site_id: str, pool_id: str, address: str) -> str:
        resp = self.api.request(
            "POST",
            f"/sites/{site_id}/upstreams",
            {"address": address, "weight": 1, "tls": False, "pool_id": pool_id},
        )
        data = self.expect_json(
            resp,
            (200, 201),
            f"POST /api/v1/sites/{site_id}/upstreams ({address})",
        )
        return extract_id(data, f"create upstream {address}")

    def create_vsite(self, site_id: str, payload: dict) -> dict:
        self.require_feature()
        resp = self.api.request(
            "POST", f"/sites/{site_id}/virtual-sites", payload
        )
        data = self.expect_json(
            resp,
            (200, 201),
            f"POST /api/v1/sites/{site_id}/virtual-sites ({payload.get('name')})",
        )
        if isinstance(data, dict) and "id" not in data:
            for key in ("item", "virtual_site"):
                if isinstance(data.get(key), dict) and "id" in data[key]:
                    return data[key]
        if not isinstance(data, dict) or "id" not in data:
            raise AssertionFailure(
                f"create virtual site {payload.get('name')!r}: response has no id: "
                f"{short(data, 400)}"
            )
        return data

    def list_vsites(self, site_id: str) -> list:
        resp = self.api.request("GET", f"/sites/{site_id}/virtual-sites")
        data = self.expect_json(
            resp, (200,), f"GET /api/v1/sites/{site_id}/virtual-sites"
        )
        if isinstance(data, dict):
            items = data.get("items")
        else:
            items = data
        if not isinstance(items, list):
            raise AssertionFailure(
                f"GET virtual-sites: response has no items list: {short(data)}"
            )
        return items

    def create_route(self, site_id: str, vsite_id: str, payload: dict) -> dict:
        resp = self.api.request(
            "POST",
            f"/sites/{site_id}/virtual-sites/{vsite_id}/routes",
            payload,
        )
        data = self.expect_json(
            resp,
            (200, 201),
            f"POST virtual-sites/{vsite_id}/routes ({payload.get('name')})",
        )
        if isinstance(data, dict) and "id" not in data:
            for key in ("item", "route"):
                if isinstance(data.get(key), dict) and "id" in data[key]:
                    return data[key]
        if not isinstance(data, dict) or "id" not in data:
            raise AssertionFailure(
                f"create route {payload.get('name')!r}: response has no id: "
                f"{short(data, 400)}"
            )
        return data

    def simulate(self, site_id: str, payload: dict) -> dict:
        self.require_feature()
        resp = self.api.request(
            "POST", f"/sites/{site_id}/route-simulate", payload
        )
        return self.expect_json(
            resp, (200,), f"POST /api/v1/sites/{site_id}/route-simulate"
        )

    def apply_site(self, site_id: str, timeout: float = 30.0) -> dict:
        self.require_feature()
        resp = self._retry_api(
            "POST",
            f"/sites/{site_id}/apply",
            {},
            timeout=timeout,
            expected=(200, 202),
        )
        if not isinstance(resp.json, dict):
            raise AssertionFailure(
                f"POST /api/v1/sites/{site_id}/apply: expected JSON, got "
                f"{resp.describe()}"
            )
        return self.wait_apply_synced(site_id, timeout=timeout)

    def wait_apply_synced(self, site_id: str, timeout: float = 30.0) -> dict:
        deadline = time.monotonic() + timeout
        last_state = None
        last_error = None
        while time.monotonic() < deadline:
            try:
                status_resp = self.api.request(
                    "GET", f"/sites/{site_id}/apply-status", timeout=5
                )
            except ConnectionFailure as exc:
                last_error = str(exc)
                time.sleep(0.4)
                continue
            if status_resp.status == 404:
                raise AssertionFailure(
                    f"GET /api/v1/sites/{site_id}/apply-status returned 404: "
                    f"{status_resp.describe()}"
                )
            if status_resp.status != 200 or not isinstance(status_resp.json, dict):
                raise AssertionFailure(
                    f"GET /api/v1/sites/{site_id}/apply-status failed: "
                    f"{status_resp.describe()}"
                )
            data = status_resp.json
            state = data.get("listener_state") or data.get("state")
            last_state = state
            if state == "synced":
                return data
            if state == "failed":
                raise AssertionFailure(
                    f"listener apply failed for site {site_id}: "
                    f"error={data.get('error')!r} agents={data.get('agents')!r}"
                )
            if state in ("pending", "applying", None):
                time.sleep(0.3)
                continue
            raise AssertionFailure(
                f"apply-status returned unknown listener_state {state!r}: {short(data)}"
            )
        raise AssertionFailure(
            f"timed out waiting for apply-status synced on site {site_id} "
            f"(last state={last_state!r}, last connection error={last_error})"
        )

    def _retry_api(
        self,
        method: str,
        path: str,
        body=None,
        timeout: float = 30.0,
        expected=(200,),
        retry_connection: bool = True,
    ) -> HttpResponse:
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            try:
                resp = self.api.request(method, path, body, timeout=8)
            except ConnectionFailure as exc:
                if not retry_connection:
                    raise
                last = str(exc)
                time.sleep(0.4)
                continue
            if resp.status in expected:
                return resp
            if resp.status in (502, 503, 504) and time.monotonic() < deadline:
                last = resp.describe(200)
                time.sleep(0.4)
                continue
            raise AssertionFailure(
                f"{method} {path}: expected HTTP {expected}, got {resp.describe()}"
            )
        raise AssertionFailure(
            f"{method} {path}: connection failed until timeout ({last})"
        )

    # ── data-plane helpers ──────────────────────────────────────────────
    def request(
        self,
        port: int,
        host: str,
        method: str = "GET",
        path: str = "/",
        headers=None,
        timeout: float = 5.0,
        tls: bool = False,
        address_host: str = "127.0.0.1",
    ) -> HttpResponse:
        return raw_http_request(
            (address_host, port),
            host,
            method=method,
            path=path,
            headers=headers,
            timeout=timeout,
            tls=tls,
        )

    def wait_backend(
        self,
        port: int,
        host: str,
        backend_port: int,
        path: str = "/",
        method: str = "GET",
        headers=None,
        timeout: float = 15.0,
        tls: bool = False,
    ) -> HttpResponse:
        expected = f"backend-{backend_port}"
        last = {"resp": None, "error": None}

        def probe():
            try:
                resp = self.request(
                    port,
                    host,
                    method=method,
                    path=path,
                    headers=headers,
                    timeout=2.5,
                    tls=tls,
                )
            except ConnectionFailure as exc:
                last["error"] = exc
                last["resp"] = None
                return None
            last["resp"] = resp
            last["error"] = None
            if resp.status == 200 and isinstance(resp.json, dict):
                if resp.json.get("backend") == expected:
                    return resp
            return None

        try:
            return wait_until(
                probe,
                timeout=timeout,
                interval=0.25,
                description=f"127.0.0.1:{port} Host={host!r} -> {expected}",
            )
        except AssertionFailure as exc:
            extra = ""
            if last["error"] is not None:
                extra = f"; last connection error: {last['error']}"
            elif last["resp"] is not None:
                extra = f"; last response: {last['resp'].describe(400)}"
            raise AssertionFailure(f"{exc}{extra}") from exc

    def wait_status(
        self,
        port: int,
        host: str,
        expected_status: int,
        path: str = "/",
        method: str = "GET",
        headers=None,
        timeout: float = 12.0,
        tls: bool = False,
        description: str = "",
    ) -> HttpResponse:
        last = {"resp": None, "error": None}

        def probe():
            try:
                resp = self.request(
                    port,
                    host,
                    method=method,
                    path=path,
                    headers=headers,
                    timeout=2.5,
                    tls=tls,
                )
            except ConnectionFailure as exc:
                last["error"] = exc
                last["resp"] = None
                return None
            last["resp"] = resp
            last["error"] = None
            return resp if resp.status == expected_status else None

        label = description or f"127.0.0.1:{port} Host={host!r} HTTP {expected_status}"
        try:
            return wait_until(probe, timeout=timeout, interval=0.25, description=label)
        except AssertionFailure as exc:
            extra = ""
            if last["error"] is not None:
                extra = f"; last connection error: {last['error']}"
            elif last["resp"] is not None:
                extra = f"; last response: {last['resp'].describe(400)}"
            raise AssertionFailure(f"{exc}{extra}") from exc

    def wait_port_closed(self, port: int, timeout: float = 12.0) -> None:
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            try:
                resp = self.request(port, "closed.invalid", timeout=1.0)
                last = resp
            except ConnectionFailure:
                return
            time.sleep(0.25)
        detail = f"; last response: {last.describe(200)}" if last else ""
        raise AssertionFailure(
            f"127.0.0.1:{port} still accepts HTTP connections after listener "
            f"deletion{detail}"
        )

    def port_open(self, port: int, timeout: float = 1.0) -> bool:
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        sock.settimeout(timeout)
        try:
            return sock.connect_ex(("127.0.0.1", port)) == 0
        finally:
            sock.close()


def _parse_port(address: str) -> int:
    if ":" not in address:
        raise ValueError(f"expected host:port, got {address!r}")
    return int(address.rsplit(":", 1)[1])
