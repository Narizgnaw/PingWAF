"""Acceptance test matrix for the PingWAF port-site / virtual-site feature.

The cases map to the API contract (§4) and behaviour contract (§1), plus the
baseline checks that prove the harness works on an older build. Every case has
a stable ID (B/T/V) and can be selected with ``--filter``.
"""

from __future__ import annotations

import json
import os
import shutil
import socket
import ssl
import subprocess
import tempfile
import threading
import time

from client import ConnectionFailure
from common import AssertionFailure, SkipTest, TestCase, require, require_eq, short, wait_until
from environment import error_code, extract_id, load_env_file  # noqa: F401 (re-exported helper)


BACKEND_PORTS = (18101, 18102, 18103, 18104, 18105)
MAIN_PORT = 18280
DEFAULT_PORT = 18281
CUSTOM_PORT = 18282
DELETE_PORT = 18283
HTTPS_PORT = 18544
ACL_PORT = 18285
ROLLBACK_PORT = 18287
ISOLATION_PORT = 18288
APPLY_PORT = 18289
MULTI_PORT_A = 18290
MULTI_PORT_B = 18291
MULTI_PORT_C = 18292
TREE_PORT_A = 18293
TREE_PORT_B = 18294


class Context:
    def __init__(self, env, echo, run_id: str, args):
        self.env = env
        self.echo = echo
        self.run_id = run_id
        self.args = args
        self._fixtures = {}
        self._fixture_errors = {}
        self._temp_dirs = []
        self.notes = []

    def host(self, prefix: str) -> str:
        return f"{prefix}.{self.run_id}.test"

    def add_note(self, text: str) -> None:
        self.notes.append(text)

    def temp_dir(self, prefix: str) -> str:
        path = tempfile.mkdtemp(prefix=prefix)
        self._temp_dirs.append(path)
        return path

    def fixture(self, name: str, builder):
        if name in self._fixtures:
            return self._fixtures[name]
        if name in self._fixture_errors:
            raise AssertionFailure(self._fixture_errors[name])
        try:
            value = builder()
        except SkipTest:
            raise
        except Exception as exc:  # noqa: BLE001 - cache setup failure for readable repeats
            message = f"fixture {name!r} setup failed: {exc}"
            self._fixture_errors[name] = message
            raise AssertionFailure(message) from exc
        self._fixtures[name] = value
        return value

    def cleanup(self) -> None:
        for path in self._temp_dirs:
            shutil.rmtree(path, ignore_errors=True)
        self._temp_dirs.clear()


# ── generic assertions ──────────────────────────────────────────────────────


def expect_backend(
    resp,
    backend_port: int,
    context: str = "",
    *,
    host: str | None = None,
    path: str | None = None,
    query: str | None = None,
    method: str | None = None,
):
    prefix = f"{context}: " if context else ""
    if resp.status != 200:
        raise AssertionFailure(
            f"{prefix}expected HTTP 200 from echo backend-{backend_port}, got "
            f"{resp.status}: {short(resp.text, 400)}"
        )
    payload = resp.json
    if not isinstance(payload, dict):
        raise AssertionFailure(
            f"{prefix}expected JSON echo body, got {short(resp.text, 400)}"
        )
    expected = f"backend-{backend_port}"
    if payload.get("backend") != expected:
        raise AssertionFailure(
            f"{prefix}expected {expected}, got backend {payload.get('backend')!r} "
            f"(body: {short(json.dumps(payload, sort_keys=True), 400)})"
        )
    if host is not None and payload.get("host") != host:
        raise AssertionFailure(
            f"{prefix}expected origin Host {host!r}, got {payload.get('host')!r}"
        )
    if path is not None and payload.get("path") != path:
        raise AssertionFailure(
            f"{prefix}expected origin path {path!r}, got {payload.get('path')!r}"
        )
    if query is not None and payload.get("query") != query:
        raise AssertionFailure(
            f"{prefix}expected origin query {query!r}, got {payload.get('query')!r}"
        )
    if method is not None and payload.get("method") != method:
        raise AssertionFailure(
            f"{prefix}expected origin method {method!r}, got {payload.get('method')!r}"
        )
    return payload


def expect_status(resp, status: int, context: str):
    if resp.status != status:
        raise AssertionFailure(
            f"{context}: expected HTTP {status}, got {resp.status}: "
            f"{short(resp.text, 400)}"
        )
    return resp


def expect_error(resp, status: int, code: str, context: str):
    if resp.status != status:
        raise AssertionFailure(
            f"{context}: expected HTTP {status} with code {code!r}, got "
            f"{resp.status}: {short(resp.text, 400)}"
        )
    actual = error_code(resp)
    if actual != code:
        raise AssertionFailure(
            f"{context}: expected error code {code!r}, got {actual!r}: "
            f"{short(resp.text, 400)}"
        )
    return resp.json


def vsite_payload(name: str, pool_id: str, hosts=None, **overrides) -> dict:
    payload = {
        "name": name,
        "remark": "",
        "enabled": True,
        "priority": 100,
        "is_default": False,
        "hosts": hosts or [],
        "match_headers": [],
        "match_query": [],
        "match_cookies": [],
        "match_methods": [],
        "match_ip_ranges": [],
        "default_pool_id": pool_id,
        "static_site": {},
        "settings": {},
    }
    payload.update(overrides)
    return payload


def route_payload(
    name: str,
    match_type: str,
    path: str,
    pool_id: str,
    *,
    priority: int = 100,
    strip_prefix: bool = False,
    rewrite_path: str | None = None,
    upstream_host: str | None = None,
):
    payload = {
        "name": name,
        "match_type": match_type,
        "path": path,
        "priority": priority,
        "pool_id": pool_id,
        "strip_prefix": strip_prefix,
        "enabled": True,
    }
    if rewrite_path is not None:
        payload["rewrite_path"] = rewrite_path
    if upstream_host is not None:
        payload["upstream_host"] = upstream_host
    return payload


def create_site_with_pool(env, name: str, port: int, backend_port: int, protocol: str = "http"):
    site = env.create_port_site(name, port, protocol=protocol)
    site_id = site["id"]
    pool_id = env.create_pool(site_id, f"pool-{backend_port}")
    env.create_upstream(site_id, pool_id, f"127.0.0.1:{backend_port}")
    return site, site_id, pool_id


# ── fixtures ────────────────────────────────────────────────────────────────


def _build_main(ctx: Context):
    env = ctx.env
    run = ctx.run_id
    site = env.create_port_site(f"e2e-main-{run}", MAIN_PORT)
    site_id = site["id"]
    pools = {}
    for port in BACKEND_PORTS:
        pool = env.create_pool(site_id, f"main-{port}")
        env.create_upstream(site_id, pool, f"127.0.0.1:{port}")
        pools[port] = pool

    vsites = {}
    exact_host = ctx.host("exact")
    wild_zone = f"wild.{run}.test"
    vsites["exact"] = env.create_vsite(
        site_id,
        vsite_payload("exact", pools[18101], [{"type": "exact", "value": exact_host}]),
    )
    vsites["wild"] = env.create_vsite(
        site_id,
        vsite_payload(
            "wild",
            pools[18102],
            [{"type": "wildcard", "value": f"*.{wild_zone}"}],
        ),
    )
    vsites["hdr"] = env.create_vsite(
        site_id,
        vsite_payload(
            "hdr",
            pools[18103],
            [{"type": "exact", "value": ctx.host("hdr")}],
            match_headers=[{"name": "x-tenant", "op": "equals", "value": "b"}],
        ),
    )
    vsites["query"] = env.create_vsite(
        site_id,
        vsite_payload(
            "query",
            pools[18103],
            [{"type": "exact", "value": ctx.host("query")}],
            match_query=[{"name": "debug", "op": "equals", "value": "1"}],
        ),
    )
    vsites["cookie"] = env.create_vsite(
        site_id,
        vsite_payload(
            "cookie",
            pools[18103],
            [{"type": "exact", "value": ctx.host("cookie")}],
            match_cookies=[{"name": "sid", "op": "equals", "value": "abc"}],
        ),
    )
    vsites["method"] = env.create_vsite(
        site_id,
        vsite_payload(
            "method",
            pools[18103],
            [{"type": "exact", "value": ctx.host("method")}],
            match_methods=["POST"],
        ),
    )
    vsites["routes"] = env.create_vsite(
        site_id,
        vsite_payload("routes", pools[18101], [{"type": "exact", "value": ctx.host("routes")}]),
    )
    routes = {}
    routes["prefix_api"] = env.create_route(
        site_id,
        vsites["routes"]["id"],
        route_payload(
            "prefix-api", "prefix", "/api", pools[18102], priority=100, strip_prefix=True
        ),
    )
    routes["exact"] = env.create_route(
        site_id,
        vsites["routes"]["id"],
        route_payload(
            "exact-route",
            "exact",
            "/exact",
            pools[18103],
            priority=100,
            rewrite_path="/rewritten",
        ),
    )
    routes["regex"] = env.create_route(
        site_id,
        vsites["routes"]["id"],
        route_payload("regex-v", "regex", r"^/v[0-9]+/", pools[18104], priority=100),
    )
    routes["prio_short"] = env.create_route(
        site_id,
        vsites["routes"]["id"],
        route_payload("prio-short", "prefix", "/prio/api", pools[18104], priority=500),
    )
    routes["prio_long"] = env.create_route(
        site_id,
        vsites["routes"]["id"],
        route_payload(
            "prio-long", "prefix", "/prio/api/v2", pools[18102], priority=100
        ),
    )
    routes["spec_short"] = env.create_route(
        site_id,
        vsites["routes"]["id"],
        route_payload("spec-short", "prefix", "/spec/api", pools[18102], priority=100),
    )
    routes["spec_long"] = env.create_route(
        site_id,
        vsites["routes"]["id"],
        route_payload(
            "spec-long", "prefix", "/spec/api/v2", pools[18104], priority=100
        ),
    )
    routes["host"] = env.create_route(
        site_id,
        vsites["routes"]["id"],
        route_payload(
            "host-override",
            "exact",
            "/host",
            pools[18102],
            priority=100,
            upstream_host=f"forced.{run}.test",
        ),
    )
    vsites["static"] = env.create_vsite(
        site_id,
        vsite_payload(
            "static",
            pools[18105],
            [{"type": "exact", "value": ctx.host("static")}],
            static_site={
                "enabled": True,
                "index_html": f"<html><body>STATIC-{run}</body></html>",
                "status_code": 200,
            },
        ),
    )
    vsites["iprange"] = env.create_vsite(
        site_id,
        vsite_payload(
            "iprange",
            pools[18105],
            [{"type": "exact", "value": ctx.host("iprange")}],
            match_ip_ranges=["10.0.0.0/8"],
        ),
    )
    vsites["pwild_wild"] = env.create_vsite(
        site_id,
        vsite_payload(
            "pwild-wild",
            pools[18103],
            [{"type": "wildcard", "value": f"*.pwild.{run}.test"}],
            priority=500,
        ),
    )
    vsites["pwild_exact"] = env.create_vsite(
        site_id,
        vsite_payload(
            "pwild-exact",
            pools[18102],
            [{"type": "exact", "value": f"a.pwild.{run}.test"}],
            priority=100,
        ),
    )
    vsites["swild_wild"] = env.create_vsite(
        site_id,
        vsite_payload(
            "swild-wild",
            pools[18103],
            [{"type": "wildcard", "value": f"*.swild.{run}.test"}],
            priority=100,
        ),
    )
    vsites["swild_exact"] = env.create_vsite(
        site_id,
        vsite_payload(
            "swild-exact",
            pools[18102],
            [{"type": "exact", "value": f"a.swild.{run}.test"}],
            priority=100,
        ),
    )

    env.apply_site(site_id)
    env.wait_backend(MAIN_PORT, exact_host, 18101)
    return {
        "site": site,
        "site_id": site_id,
        "pools": pools,
        "vsites": vsites,
        "routes": routes,
        "wild_zone": wild_zone,
    }


def get_main(ctx: Context):
    return ctx.fixture("main", lambda: _build_main(ctx))


def _build_default(ctx: Context):
    env = ctx.env
    site, site_id, pool_id = create_site_with_pool(
        env, f"e2e-default-{ctx.run_id}", DEFAULT_PORT, 18105
    )
    env.create_vsite(
        site_id,
        vsite_payload(
            "fallback",
            pool_id,
            [],
            is_default=True,
            priority=0,
        ),
    )
    env.apply_site(site_id)
    env.wait_backend(DEFAULT_PORT, ctx.host("unknown-on-default"), 18105)
    return {"site": site, "site_id": site_id, "pool_id": pool_id}


def get_default(ctx: Context):
    return ctx.fixture("default", lambda: _build_default(ctx))


def _build_custom(ctx: Context):
    env = ctx.env
    body = f"custom-body-{ctx.run_id}"
    site = env.create_port_site(
        f"e2e-custom-{ctx.run_id}",
        CUSTOM_PORT,
        unmatched_action="custom_response",
        custom_response={
            "status_code": 418,
            "content_type": "text/plain; charset=utf-8",
            "body": body,
            "headers": [{"name": "X-Custom", "value": "yes"}],
        },
    )
    site_id = site["id"]
    env.apply_site(site_id)
    env.wait_status(
        CUSTOM_PORT,
        ctx.host("missing-on-custom"),
        418,
        description="custom_response unmatched status 418",
    )
    return {"site": site, "site_id": site_id, "body": body}


def get_custom(ctx: Context):
    return ctx.fixture("custom", lambda: _build_custom(ctx))


def _build_acl(ctx: Context):
    env = ctx.env
    site, site_id, pool_id = create_site_with_pool(
        env, f"e2e-acl-{ctx.run_id}", ACL_PORT, 18101
    )
    acl_host = ctx.host("acl")
    vsite = env.create_vsite(
        site_id,
        vsite_payload("acl-vsite", pool_id, [{"type": "exact", "value": acl_host}]),
    )
    env.apply_site(site_id)
    env.wait_backend(ACL_PORT, acl_host, 18101)
    return {
        "site": site,
        "site_id": site_id,
        "pool_id": pool_id,
        "vsite": vsite,
        "host": acl_host,
    }


def get_acl(ctx: Context):
    return ctx.fixture("acl", lambda: _build_acl(ctx))


def _openssl_bin():
    path = shutil.which("openssl")
    if not path:
        raise SkipTest("openssl CLI is not installed; TLS certificate check skipped")
    return path


def _generate_self_signed(host: str, directory: str):
    openssl = _openssl_bin()
    cert_path = os.path.join(directory, f"{host}.crt")
    key_path = os.path.join(directory, f"{host}.key")
    result = subprocess.run(
        [
            openssl,
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            key_path,
            "-out",
            cert_path,
            "-days",
            "2",
            "-subj",
            f"/CN={host}",
            "-addext",
            f"subjectAltName=DNS:{host}",
        ],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if result.returncode != 0:
        raise AssertionFailure(
            f"openssl failed generating self-signed cert for {host}: "
            f"{short(result.stderr, 400)}"
        )
    with open(cert_path, "r", encoding="utf-8") as handle:
        cert_pem = handle.read()
    with open(key_path, "r", encoding="utf-8") as handle:
        key_pem = handle.read()
    return cert_pem, key_pem


def _fetch_peer_certificate(port: int, sni: str) -> str:
    openssl = _openssl_bin()
    result = subprocess.run(
        [
            openssl,
            "s_client",
            "-connect",
            f"127.0.0.1:{port}",
            "-servername",
            sni,
            "-showcerts",
        ],
        input="",
        capture_output=True,
        text=True,
        timeout=12,
    )
    output = result.stdout + "\n" + result.stderr
    begin = output.find("-----BEGIN CERTIFICATE-----")
    end = output.find("-----END CERTIFICATE-----")
    if begin < 0 or end < 0:
        raise AssertionFailure(
            f"openssl s_client to 127.0.0.1:{port} SNI={sni} returned no "
            f"certificate: {short(output, 400)}"
        )
    return output[begin : end + len("-----END CERTIFICATE-----")]


def _certificate_text(cert_pem: str) -> str:
    openssl = _openssl_bin()
    result = subprocess.run(
        [
            openssl,
            "x509",
            "-noout",
            "-subject",
            "-nameopt",
            "RFC2253",
            "-ext",
            "subjectAltName",
        ],
        input=cert_pem,
        capture_output=True,
        text=True,
        timeout=12,
    )
    if result.returncode != 0:
        raise AssertionFailure(
            f"openssl x509 failed to parse peer cert: {short(result.stderr, 300)}"
        )
    return result.stdout


def _build_https(ctx: Context):
    env = ctx.env
    _openssl_bin()
    site, site_id, pool_id = create_site_with_pool(
        env, f"e2e-tls-{ctx.run_id}", HTTPS_PORT, 18101, protocol="https"
    )
    hosts = {"a": ctx.host("cert-a"), "b": ctx.host("cert-b")}
    vsites = {}
    cert_dir = ctx.temp_dir("pingwaf-e2e-certs-")
    for key, host in hosts.items():
        vsites[key] = env.create_vsite(
            site_id,
            vsite_payload(f"cert-{key}", pool_id, [{"type": "exact", "value": host}]),
        )
    for key, host in hosts.items():
        cert_pem, key_pem = _generate_self_signed(host, cert_dir)
        resp = env.api.request(
            "PUT",
            f"/sites/{site_id}/virtual-sites/{vsites[key]['id']}/ssl",
            {
                "domain": host,
                "cert_pem": cert_pem,
                "key_pem": key_pem,
                "https_enabled": True,
            },
        )
        env.expect_json(
            resp,
            (200, 201),
            f"PUT /sites/{site_id}/virtual-sites/{vsites[key]['id']}/ssl",
        )
    env.apply_site(site_id)
    return {
        "site": site,
        "site_id": site_id,
        "pool_id": pool_id,
        "hosts": hosts,
        "vsites": vsites,
        "cert_dir": cert_dir,
    }


def get_https(ctx: Context):
    return ctx.fixture("https", lambda: _build_https(ctx))


def _build_rollback(ctx: Context):
    env = ctx.env
    site = env.create_port_site(f"e2e-rollback-{ctx.run_id}", ROLLBACK_PORT)
    site_id = site["id"]
    pools = {}
    for port in (18101, 18102):
        pool = env.create_pool(site_id, f"rollback-{port}")
        env.create_upstream(site_id, pool, f"127.0.0.1:{port}")
        pools[port] = pool
    payload = vsite_payload(
        "rollback-vsite",
        pools[18101],
        [{"type": "exact", "value": ctx.host("rollback")}],
    )
    vsite = env.create_vsite(site_id, payload)
    env.apply_site(site_id)
    env.wait_backend(ROLLBACK_PORT, ctx.host("rollback"), 18101)
    return {
        "site": site,
        "site_id": site_id,
        "pools": pools,
        "vsite": vsite,
        "payload": payload,
        "host": ctx.host("rollback"),
    }


def get_rollback(ctx: Context):
    return ctx.fixture("rollback", lambda: _build_rollback(ctx))


# ── baseline tests ──────────────────────────────────────────────────────────


def test_b01_health_and_login(ctx: Context):
    env = ctx.env
    resp = env.api.request("GET", "/healthz", headers={"Authorization": ""})
    if resp.status != 200:
        raise AssertionFailure(f"GET /healthz failed: {resp.describe()}")
    payload = resp.json
    if not isinstance(payload, dict) or payload.get("status") != "ok":
        raise AssertionFailure(f"GET /healthz unexpected body: {short(payload)}")
    require(env.api.token, "admin login did not yield an access token")


def test_b02_baseline_site_reachable(ctx: Context):
    env = ctx.env
    sites = env.list_sites()
    existing = None
    for site in sites:
        if site.get("domain") == "test.local":
            existing = site
            break
    if existing is not None:
        last = {"error": None, "resp": None}

        def probe():
            try:
                resp = env.request(env.default_http_port, "test.local", timeout=3)
            except ConnectionFailure as exc:
                last["error"] = exc
                last["resp"] = None
                return None
            last["resp"] = resp
            last["error"] = None
            if resp.status == 200 and "PINGWAF-TEST-ORIGIN-18081" in resp.text:
                return resp
            return None

        try:
            wait_until(
                probe,
                timeout=15,
                interval=0.25,
                description=(
                    f"existing test.local site on 127.0.0.1:{env.default_http_port}"
                ),
            )
        except AssertionFailure as exc:
            if last["error"] is not None:
                detail = f"last error: {last['error']}"
            elif last["resp"] is not None:
                detail = f"last response: {last['resp'].describe(300)}"
            else:
                detail = "no response"
            raise AssertionFailure(
                f"existing test.local site not reachable: {exc}; {detail}"
            ) from exc
        seed = "existing test.local site reachable via data plane"
    else:
        # Fresh database (CI): create a legacy site with the old API to prove
        # the data plane path works end to end.
        domain = f"baseline.{ctx.run_id}.test"
        resp = env.api.request(
            "POST",
            "/sites",
            {
                "name": f"e2e-baseline-{ctx.run_id}",
                "domain": domain,
                "upstream_address": "127.0.0.1:18102",
                "status": "active",
            },
        )
        data = env.expect_json(resp, (200, 201), "legacy POST /api/v1/sites")
        site_id = extract_id(data, "legacy POST /api/v1/sites")
        env.tracked_sites.append(site_id)
        site_obj = data.get("site", data) if isinstance(data, dict) else {}
        port = int(site_obj.get("listen_port") or env.default_http_port)
        env.wait_backend(port, domain, 18102)
        seed = f"created baseline site {domain} on port {port}"
    ctx.add_note(seed)


def test_b03_echo_backends_direct(ctx: Context):
    for port in BACKEND_PORTS:
        host = f"echo-{port}.local"
        resp = ctx.env.request(port, host, path="/probe", headers={"X-Probe": "1"})
        expect_backend(
            resp,
            port,
            f"direct echo backend {port}",
            host=host,
            path="/probe",
            method="GET",
        )
        payload = resp.json
        if payload["headers"].get("x-probe") != "1":
            raise AssertionFailure(
                f"echo backend {port} did not echo X-Probe header: {short(payload)}"
            )


# ── feature tests ───────────────────────────────────────────────────────────


def test_t00_default_system_sites(ctx: Context):
    env = ctx.env
    sites = env.list_sites()
    found = {}
    for site in sites:
        if site.get("is_system") is True:
            found[(site.get("listen_port"), site.get("protocol"))] = site
    missing = []
    for key in ((80, "http"), (443, "https")):
        if key not in found:
            missing.append(key)
    if missing:
        summary = [
            (s.get("listen_port"), s.get("protocol"), s.get("is_system"))
            for s in sites
        ]
        raise AssertionFailure(
            "default system port sites missing (expected is_system=true for "
            f"80/http and 443/https); missing={missing}; sites={summary}; "
            "is the port-site migration applied on this build?"
        )
    require(
        found[(80, "http")].get("is_system") is True
        and found[(443, "https")].get("is_system") is True,
        "system sites did not report is_system=true",
    )


def _hammer_old_port(ctx: Context, main, stop_event, stats, lock):
    env = ctx.env
    # `/api/users` is routed to pool 18102 only under the "routes" virtual
    # site; the "exact" vsite uses its default pool 18101.
    host = ctx.host("routes")

    def worker():
        while not stop_event.is_set():
            try:
                resp = env.request(
                    MAIN_PORT, host, path="/api/users", timeout=2.0
                )
                ok = (
                    resp.status == 200
                    and isinstance(resp.json, dict)
                    and resp.json.get("backend") == "backend-18102"
                )
                with lock:
                    stats["total"] += 1
                    if ok:
                        stats["ok"] += 1
                    else:
                        stats["failures"].append(resp.describe(160))
            except Exception as exc:  # noqa: BLE001 - load loop records every failure
                with lock:
                    stats["total"] += 1
                    stats["failures"].append(f"{type(exc).__name__}: {exc}")
            time.sleep(0.01)

    threads = [threading.Thread(target=worker, daemon=True) for _ in range(4)]
    for thread in threads:
        thread.start()
    return threads


def test_t01_port_isolated_and_apply(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    env.require_feature()
    # Warm up the load loop before adding the listener.
    stats = {"total": 0, "ok": 0, "failures": []}
    lock = threading.Lock()
    stop_event = threading.Event()
    threads = _hammer_old_port(ctx, main, stop_event, stats, lock)
    try:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and stats["total"] < 10:
            time.sleep(0.05)
        require(
            stats["total"] >= 10,
            f"load loop against existing port {MAIN_PORT} did not start "
            f"(total={stats['total']}, failures={stats['failures'][:3]})",
        )
        site, site_id, pool_id = create_site_with_pool(
            env, f"e2e-isolation-{ctx.run_id}", ISOLATION_PORT, 18103
        )
        iso_host = ctx.host("isolation")
        env.create_vsite(
            site_id,
            vsite_payload("iso", pool_id, [{"type": "exact", "value": iso_host}]),
        )
        env.apply_site(site_id)
        env.wait_backend(ISOLATION_PORT, iso_host, 18103)
    finally:
        stop_event.set()
        for thread in threads:
            thread.join(timeout=3)

    total = stats["total"]
    ok = stats["ok"]
    rate = ok / total if total else 0.0
    ctx.add_note(
        f"concurrent loop: {ok}/{total} ({rate * 100:.1f}%) requests to existing "
        f"port {MAIN_PORT} succeeded during add+apply; failures="
        f"{len(stats['failures'])}"
    )
    require(total >= 10, f"load loop produced too few samples: {total}")
    if rate < 0.99:
        raise AssertionFailure(
            f"existing port {MAIN_PORT} was affected by adding port "
            f"{ISOLATION_PORT}: success {ok}/{total} ({rate * 100:.1f}%); "
            f"sample failures={stats['failures'][:5]}"
        )
    # Old port still routes correctly after apply; new port serves its backend.
    resp = env.request(MAIN_PORT, ctx.host("exact"), path="/")
    expect_backend(resp, 18101, "existing port after apply", host=ctx.host("exact"))
    resp = env.request(ISOLATION_PORT, iso_host, path="/")
    expect_backend(resp, 18103, "new port after apply", host=iso_host)


def test_t02_port_conflict_409(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    env.require_feature()
    # MAIN_PORT is already held by the main site.
    resp = env.api.request(
        "POST",
        "/sites",
        {
            "name": f"e2e-conflict-{ctx.run_id}",
            "listen_addr": "127.0.0.1",
            "listen_port": MAIN_PORT,
            "protocol": "http",
            "target_tags": [],
            "status": "active",
            "unmatched_action": "not_found",
            "custom_response": {},
            "static_site": {},
            "socket_opts": {},
            "ip_acl_default": "allow",
        },
    )
    data = expect_error(resp, 409, "site.listener_conflict", "duplicate port 18280")
    err = data.get("error") if isinstance(data, dict) else None
    details = err.get("details") if isinstance(err, dict) else None
    require(
        isinstance(details, dict) and details.get("conflict_site_id") == main["site_id"],
        f"409 listener_conflict details should name the conflicting site "
        f"{main['site_id']}: {short(resp.text, 400)}",
    )


def test_t03_host_exact_hit_and_miss(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    host = ctx.host("exact")
    resp = env.request(MAIN_PORT, host, path="/")
    expect_backend(resp, 18101, "exact host hit", host=host)
    # Host normalization: uppercase + :port + trailing dot all collapse to the
    # stored exact host.
    normalized = f"EXACT.{ctx.run_id}.TEST.:{MAIN_PORT}"
    resp = env.request(MAIN_PORT, normalized, path="/")
    expect_backend(resp, 18101, "normalized exact host hit", host=normalized)
    resp = env.request(MAIN_PORT, ctx.host("no-such-host"), path="/")
    expect_status(resp, 404, "unknown host on main port")


def test_t04_wildcard_single_label(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    zone = main["wild_zone"]  # wild.<run>.test
    resp = env.request(MAIN_PORT, f"x.{zone}", path="/")
    expect_backend(resp, 18102, "wildcard single-label hit", host=f"x.{zone}")
    resp = env.request(MAIN_PORT, zone, path="/")
    expect_status(resp, 404, "wildcard apex must not match *.zone")
    resp = env.request(MAIN_PORT, f"a.b.{zone}", path="/")
    expect_status(resp, 404, "wildcard multi-label a.b.zone must not match *.zone")


def test_t05_header_condition(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("hdr")
    resp = env.request(MAIN_PORT, host, headers={"X-Tenant": "b"})
    expect_backend(resp, 18103, "header x-tenant equals b")
    # Header names and values are matched case-insensitively by default.
    resp = env.request(MAIN_PORT, host, headers={"x-tenant": "B"})
    expect_backend(resp, 18103, "header condition case-insensitive")
    resp = env.request(MAIN_PORT, host)
    expect_status(resp, 404, "missing header must not match header condition")
    resp = env.request(MAIN_PORT, host, headers={"X-Tenant": "other"})
    expect_status(resp, 404, "wrong header value must not match")


def test_t06_query_condition(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("query")
    resp = env.request(MAIN_PORT, host, path="/?debug=1")
    expect_backend(resp, 18103, "query debug=1 hit")
    resp = env.request(MAIN_PORT, host, path="/")
    expect_status(resp, 404, "missing query parameter must not match")
    resp = env.request(MAIN_PORT, host, path="/?debug=0")
    expect_status(resp, 404, "wrong query value must not match")


def test_t07_cookie_condition(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("cookie")
    resp = env.request(MAIN_PORT, host, headers={"Cookie": "sid=abc; theme=dark"})
    expect_backend(resp, 18103, "cookie sid=abc hit")
    resp = env.request(MAIN_PORT, host, headers={"Cookie": "theme=dark"})
    expect_status(resp, 404, "missing cookie must not match")
    resp = env.request(MAIN_PORT, host, headers={"Cookie": "sid=nope"})
    expect_status(resp, 404, "wrong cookie value must not match")


def test_t08_method_condition(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("method")
    resp = env.request(MAIN_PORT, host, method="POST")
    expect_backend(resp, 18103, "method POST hit", method="POST")
    resp = env.request(MAIN_PORT, host, method="GET")
    expect_status(resp, 404, "method GET must not match POST-only vsite")


def test_t09_unmatched_404(ctx: Context):
    env = ctx.env
    get_main(ctx)
    resp = env.request(MAIN_PORT, ctx.host("definitely-unmatched"), path="/x")
    expect_status(resp, 404, "unmatched host on site without default vsite")
    require(
        "backend" not in resp.text.lower(),
        f"unmatched request must not be proxied to an origin: {short(resp.text, 300)}",
    )


def test_t10_default_vsite_fallback(ctx: Context):
    env = ctx.env
    get_default(ctx)
    host = ctx.host("unknown-on-default")
    resp = env.request(DEFAULT_PORT, host, path="/fallback")
    expect_backend(resp, 18105, "default vsite fallback", host=host)


def test_t11_custom_response(ctx: Context):
    env = ctx.env
    custom = get_custom(ctx)
    resp = env.request(CUSTOM_PORT, ctx.host("missing-on-custom"), path="/")
    expect_status(resp, 418, "unmatched_action=custom_response status")
    if custom["body"] not in resp.text:
        raise AssertionFailure(
            f"custom_response body missing {custom['body']!r}: {resp.describe(400)}"
        )
    header = resp.header("x-custom")
    require_eq(header, "yes", "custom_response extra header X-Custom")
    content_type = resp.header("content-type") or ""
    require(
        "text/plain" in content_type,
        f"custom_response content_type expected text/plain, got {content_type!r}",
    )


def test_t12_site_policy_overrides_vsite(ctx: Context):
    env = ctx.env
    acl = get_acl(ctx)
    site_id = acl["site_id"]
    vsite_id = acl["vsite"]["id"]
    host = acl["host"]
    rule_ids = []
    try:
        vsite_rule = env.api.request(
            "POST",
            f"/sites/{site_id}/ip-rules",
            {
                "name": f"vsite-allow-{ctx.run_id}",
                "ip_ranges": ["127.0.0.1/32"],
                "action": "allow",
                "enabled": True,
                "virtual_site_id": vsite_id,
            },
        )
        vsite_rule_json = env.expect_json(
            vsite_rule, (200, 201), "create vsite-level allow IP rule"
        )
        vsite_rule_id = extract_id(vsite_rule_json, "vsite IP rule")
        rule_ids.append((vsite_rule_json, vsite_rule_id))
        if isinstance(vsite_rule_json, dict) and "virtual_site_id" in vsite_rule_json:
            require_eq(
                vsite_rule_json.get("virtual_site_id"),
                vsite_id,
                "vsite-level IP rule must persist virtual_site_id",
            )
        env.wait_backend(ACL_PORT, host, 18101, timeout=12)
        site_rule = env.api.request(
            "POST",
            f"/sites/{site_id}/ip-rules",
            {
                "name": f"site-block-{ctx.run_id}",
                "ip_ranges": ["127.0.0.1/32"],
                "action": "block",
                "enabled": True,
            },
        )
        site_rule_json = env.expect_json(
            site_rule, (200, 201), "create site-level block IP rule"
        )
        site_rule_id = extract_id(site_rule_json, "site IP rule")
        rule_ids.append((site_rule_json, site_rule_id))
        resp = env.wait_status(
            ACL_PORT,
            host,
            403,
            timeout=12,
            description="site-level block IP rule overrides vsite-level allow",
        )
        expect_status(resp, 403, "site policy priority over vsite policy")
    finally:
        for _, rule_id in rule_ids:
            try:
                env.api.request("DELETE", f"/sites/{site_id}/ip-rules/{rule_id}")
            except Exception:
                pass


def test_t13_port_ip_blacklist_whitelist(ctx: Context):
    env = ctx.env
    acl = get_acl(ctx)
    site_id = acl["site_id"]
    host = acl["host"]
    block_rule_id = None
    allow_rule_id = None
    try:
        blocked = env.api.request(
            "POST",
            f"/sites/{site_id}/ip-rules",
            {
                "name": f"site-block-acl-{ctx.run_id}",
                "ip_ranges": ["127.0.0.1/32"],
                "action": "block",
                "enabled": True,
            },
        )
        block_json = env.expect_json(blocked, (200, 201), "create port blacklist rule")
        block_rule_id = extract_id(block_json, "port blacklist rule")
        resp = env.wait_status(
            ACL_PORT,
            host,
            403,
            timeout=12,
            description="port-level IP blacklist blocks 127.0.0.1",
        )
        expect_status(resp, 403, "port-level IP blacklist")
        env.api.request("DELETE", f"/sites/{site_id}/ip-rules/{block_rule_id}")
        block_rule_id = None
        env.wait_status(
            ACL_PORT,
            host,
            200,
            timeout=12,
            description="allowed again after removing blacklist",
        )

        # Whitelist: default-deny plus an explicit allow for loopback.
        env.update_site(site_id, {"ip_acl_default": "deny"})
        resp = env.wait_status(
            ACL_PORT,
            host,
            403,
            timeout=12,
            description="ip_acl_default=deny blocks 127.0.0.1 without allow rule",
        )
        expect_status(resp, 403, "port-level default deny")
        allowed = env.api.request(
            "POST",
            f"/sites/{site_id}/ip-rules",
            {
                "name": f"site-allow-acl-{ctx.run_id}",
                "ip_ranges": ["127.0.0.1/32"],
                "action": "allow",
                "enabled": True,
            },
        )
        allow_json = env.expect_json(allowed, (200, 201), "create port whitelist rule")
        allow_rule_id = extract_id(allow_json, "port whitelist rule")
        env.wait_backend(ACL_PORT, host, 18101, timeout=12)
    finally:
        if block_rule_id:
            try:
                env.api.request("DELETE", f"/sites/{site_id}/ip-rules/{block_rule_id}")
            except Exception:
                pass
        if allow_rule_id:
            try:
                env.api.request("DELETE", f"/sites/{site_id}/ip-rules/{allow_rule_id}")
            except Exception:
                pass
        try:
            env.update_site(site_id, {"ip_acl_default": "allow"})
            env.wait_backend(ACL_PORT, host, 18101, timeout=12)
        except Exception:
            pass


def test_t14_static_page(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    host = ctx.host("static")
    resp = env.request(MAIN_PORT, host, path="/")
    expect_status(resp, 200, "static page request")
    marker = f"STATIC-{ctx.run_id}"
    if marker not in resp.text:
        raise AssertionFailure(
            f"static page body missing {marker!r}: {resp.describe(400)}"
        )
    if '"backend"' in resp.text:
        raise AssertionFailure(
            "static page location should be served by the mock plugin, not the "
            f"origin pool: {resp.describe(300)}"
        )


def test_t15_per_vsite_certificates(ctx: Context):
    env = ctx.env
    tls_fixture = get_https(ctx)
    hosts = tls_fixture["hosts"]
    site_id = tls_fixture["site_id"]
    # API-layer check: each virtual site has its own uploaded certificate.
    for key, host in hosts.items():
        vsite_id = tls_fixture["vsites"][key]["id"]
        resp = env.api.request(
            "GET", f"/sites/{site_id}/virtual-sites/{vsite_id}/ssl"
        )
        data = env.expect_json(
            resp, (200,), f"GET vsite {key} ssl"
        )
        require(
            isinstance(data, dict) and data.get("domain") == host,
            f"vsite {key} ssl domain expected {host!r}, got {short(data)}",
        )
    # Wire-level check: SNI selects the matching certificate CN/SAN.
    for key, host in hosts.items():
        other_host = hosts["b" if key == "a" else "a"]
        last = {"text": None, "err": None}

        def probe():
            try:
                cert_pem = _fetch_peer_certificate(HTTPS_PORT, host)
                text = _certificate_text(cert_pem)
            except AssertionFailure as exc:
                last["err"] = str(exc)
                return None
            last["text"] = text
            last["err"] = None
            if host.lower() in text.lower() and other_host.lower() not in text.lower():
                return cert_pem
            return None

        try:
            cert = wait_until(
                probe,
                timeout=15,
                interval=0.5,
                description=f"SNI {host} serves its own certificate",
            )
        except AssertionFailure as exc:
            raise AssertionFailure(
                f"{exc}; last served certificate: "
                f"{short(last['text'], 400)}; probe error: {last['err']}"
            ) from exc
        text = _certificate_text(cert)
        require(
            host.lower() in text.lower(),
            f"certificate for SNI {host} does not contain host in subject/SAN: {short(text, 400)}",
        )
    # Full HTTPS request with SNI cert-a reaches backend-18101.
    status, body = _https_get(HTTPS_PORT, hosts["a"], hosts["a"])
    require_eq(status, 200, f"HTTPS request with SNI {hosts['a']}")
    try:
        payload = json.loads(body)
    except ValueError:
        payload = None
    require(
        isinstance(payload, dict) and payload.get("backend") == "backend-18101",
        f"HTTPS request routed to unexpected body: {short(body, 300)}",
    )


def test_t16_route_prefix_strip(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("routes")
    resp = env.request(MAIN_PORT, host, path="/api/users?x=1")
    expect_backend(
        resp,
        18102,
        "prefix route with strip_prefix",
        host=host,
        path="/users",
        query="x=1",
    )


def test_t17_route_exact_rewrite(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("routes")
    resp = env.request(MAIN_PORT, host, path="/exact?keep=1")
    expect_backend(
        resp,
        18103,
        "exact route with rewrite_path",
        host=host,
        path="/rewritten",
        query="keep=1",
    )


def test_t18_route_regex(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("routes")
    resp = env.request(MAIN_PORT, host, path="/v12/things")
    expect_backend(resp, 18104, "regex route match", host=host, path="/v12/things")
    resp = env.request(MAIN_PORT, host, path="/vx/things")
    expect_backend(resp, 18101, "regex route miss -> vsite default pool", host=host)


def test_t19_route_priority_and_specificity(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("routes")
    # Explicit priority wins over a longer prefix.
    resp = env.request(MAIN_PORT, host, path="/prio/api/v2/x")
    expect_backend(
        resp,
        18104,
        "route priority 500 short prefix beats priority 100 long prefix",
        host=host,
    )
    # Equal priority: longer prefix wins.
    resp = env.request(MAIN_PORT, host, path="/spec/api/v2/x")
    expect_backend(
        resp,
        18104,
        "equal priority longer prefix wins",
        host=host,
    )


def test_t20_route_upstream_host(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("routes")
    resp = env.request(MAIN_PORT, host, path="/host")
    expect_backend(
        resp,
        18102,
        "route upstream_host override",
        host=f"forced.{ctx.run_id}.test",
    )


def test_t21_simulator_matches_runtime(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    site_id = main["site_id"]
    vsites = main["vsites"]
    routes = main["routes"]
    run = ctx.run_id
    fixtures = [
        {
            "name": "exact",
            "sim": {
                "host": ctx.host("exact"),
                "method": "GET",
                "path": "/",
                "headers": {},
            },
            "actual": {"host": ctx.host("exact"), "method": "GET", "path": "/"},
            "matched": True,
            "vsite": "exact",
            "route": None,
            "backend": 18101,
        },
        {
            "name": "wildcard",
            "sim": {
                "host": f"x.{main['wild_zone']}",
                "method": "GET",
                "path": "/",
                "headers": {},
            },
            "actual": {
                "host": f"x.{main['wild_zone']}",
                "method": "GET",
                "path": "/",
            },
            "matched": True,
            "vsite": "wild",
            "route": None,
            "backend": 18102,
        },
        {
            "name": "header",
            "sim": {
                "host": ctx.host("hdr"),
                "method": "GET",
                "path": "/",
                "headers": {"x-tenant": "b"},
            },
            "actual": {
                "host": ctx.host("hdr"),
                "method": "GET",
                "path": "/",
                "headers": {"X-Tenant": "b"},
            },
            "matched": True,
            "vsite": "hdr",
            "route": None,
            "backend": 18103,
        },
        {
            "name": "query",
            "sim": {
                "host": ctx.host("query"),
                "method": "GET",
                "path": "/",
                "query": "debug=1",
                "headers": {},
            },
            "actual": {
                "host": ctx.host("query"),
                "method": "GET",
                "path": "/?debug=1",
            },
            "matched": True,
            "vsite": "query",
            "route": None,
            "backend": 18103,
        },
        {
            "name": "cookie",
            "sim": {
                "host": ctx.host("cookie"),
                "method": "GET",
                "path": "/",
                "headers": {},
                "cookies": {"sid": "abc"},
            },
            "actual": {
                "host": ctx.host("cookie"),
                "method": "GET",
                "path": "/",
                "headers": {"Cookie": "sid=abc"},
            },
            "matched": True,
            "vsite": "cookie",
            "route": None,
            "backend": 18103,
        },
        {
            "name": "method",
            "sim": {
                "host": ctx.host("method"),
                "method": "POST",
                "path": "/",
                "headers": {},
            },
            "actual": {
                "host": ctx.host("method"),
                "method": "POST",
                "path": "/",
            },
            "matched": True,
            "vsite": "method",
            "route": None,
            "backend": 18103,
        },
        {
            "name": "route-prefix",
            "sim": {
                "host": ctx.host("routes"),
                "method": "GET",
                "path": "/api/users",
                "headers": {},
            },
            "actual": {
                "host": ctx.host("routes"),
                "method": "GET",
                "path": "/api/users",
            },
            "matched": True,
            "vsite": "routes",
            "route": "prefix_api",
            "backend": 18102,
            "path_expected": "/users",
        },
        {
            "name": "route-exact",
            "sim": {
                "host": ctx.host("routes"),
                "method": "GET",
                "path": "/exact",
                "headers": {},
            },
            "actual": {
                "host": ctx.host("routes"),
                "method": "GET",
                "path": "/exact",
            },
            "matched": True,
            "vsite": "routes",
            "route": "exact",
            "backend": 18103,
            "path_expected": "/rewritten",
        },
        {
            "name": "unmatched",
            "sim": {
                "host": ctx.host("unmatched-sim"),
                "method": "GET",
                "path": "/",
                "headers": {},
            },
            "actual": {
                "host": ctx.host("unmatched-sim"),
                "method": "GET",
                "path": "/",
            },
            "matched": False,
            "vsite": None,
            "route": None,
            "backend": None,
        },
        {
            "name": "normalized-host",
            "sim": {
                "host": f"EXACT.{run}.TEST:{MAIN_PORT}",
                "method": "GET",
                "path": "/",
                "headers": {},
            },
            "actual": {
                "host": f"EXACT.{run}.TEST:{MAIN_PORT}",
                "method": "GET",
                "path": "/",
            },
            "matched": True,
            "vsite": "exact",
            "route": None,
            "backend": 18101,
        },
    ]
    for item in fixtures:
        name = item["name"]
        sim = env.simulate(site_id, item["sim"])
        require(
            isinstance(sim, dict),
            f"simulator {name}: response is not an object: {short(sim)}",
        )
        require(
            sim.get("matched") is item["matched"],
            f"simulator {name}: expected matched={item['matched']}, got "
            f"{sim.get('matched')!r} ({short(sim, 400)})",
        )
        if item["matched"]:
            vsite = sim.get("virtual_site") or {}
            expected_vsite_id = vsites[item["vsite"]]["id"]
            require_eq(
                vsite.get("id"),
                expected_vsite_id,
                f"simulator {name}: virtual_site id",
            )
            if item["route"] is not None:
                route = sim.get("route") or {}
                require_eq(
                    route.get("id"),
                    routes[item["route"]]["id"],
                    f"simulator {name}: route id",
                )
        else:
            require(
                not sim.get("virtual_site"),
                f"simulator {name}: unmatched response carried a virtual_site: "
                f"{short(sim, 400)}",
            )
        trace = sim.get("trace")
        require(
            isinstance(trace, list) and len(trace) > 0,
            f"simulator {name}: trace must be a non-empty list: {short(sim, 400)}",
        )
        actual = item["actual"]
        resp = env.request(
            MAIN_PORT,
            actual["host"],
            method=actual["method"],
            path=actual["path"],
            headers=actual.get("headers"),
        )
        if item["matched"]:
            expect_backend(
                resp,
                item["backend"],
                f"runtime for simulator fixture {name}",
                path=item.get("path_expected"),
            )
        else:
            expect_status(resp, 404, f"runtime for simulator fixture {name}")


def test_t22_delete_port_closes_listener(ctx: Context):
    env = ctx.env
    env.require_feature()
    site, site_id, pool_id = create_site_with_pool(
        env, f"e2e-delete-{ctx.run_id}", DELETE_PORT, 18104
    )
    host = ctx.host("delete")
    env.create_vsite(
        site_id,
        vsite_payload("delete", pool_id, [{"type": "exact", "value": host}]),
    )
    env.apply_site(site_id)
    env.wait_backend(DELETE_PORT, host, 18104)

    resp = env.delete_site(site_id)
    if resp.status not in (200, 202, 204):
        raise AssertionFailure(
            f"DELETE /api/v1/sites/{site_id}: expected 200/202/204, got "
            f"{resp.describe()}"
        )
    # Listener application is installation-wide; trigger it from a surviving
    # site (deleting a site removes the site id itself, so it cannot be the
    # apply target).
    survivors = [
        s
        for s in env.list_sites()
        if s.get("id") != site_id and s.get("status", "active") == "active"
    ]
    if survivors:
        env.apply_site(survivors[0]["id"], timeout=25)
    env.wait_port_closed(DELETE_PORT, timeout=15)


def test_t23_legacy_api_compatibility(ctx: Context):
    env = ctx.env
    domain = f"legacy.{ctx.run_id}.test"
    resp = env.api.request(
        "POST",
        "/sites",
        {
            "name": f"e2e-legacy-{ctx.run_id}",
            "domain": domain,
            "upstream_address": "127.0.0.1:18102",
            "status": "active",
        },
    )
    if resp.status not in (200, 201):
        raise AssertionFailure(
            f"legacy POST /api/v1/sites {{domain, upstream_address}} failed: "
            f"{resp.describe()}"
        )
    data = resp.json
    if not isinstance(data, dict):
        raise AssertionFailure(
            f"legacy POST /sites returned non-JSON: {short(data)}"
        )
    site_id = extract_id(data, "legacy POST /sites")
    env.tracked_sites.append(site_id)
    site_obj = data.get("site") if isinstance(data.get("site"), dict) else data
    port = int(site_obj.get("listen_port") or env.default_http_port)
    env.wait_backend(port, domain, 18102, timeout=20)
    if env.feature_probe()[0]:
        vsites = env.list_vsites(site_id)
        found = any(
            any(
                isinstance(h, dict)
                and h.get("type") == "exact"
                and h.get("value") == domain
                for h in (vsite.get("hosts") or [])
            )
            for vsite in vsites
        )
        require(
            found,
            f"legacy POST /sites did not create a virtual site for {domain}; "
            f"virtual sites: {short(vsites, 500)}",
        )
    ctx.add_note(f"legacy site served on port {port}")


def test_t24_config_rollback(ctx: Context):
    env = ctx.env
    rb = get_rollback(ctx)
    site_id = rb["site_id"]
    vsite_id = rb["vsite"]["id"]
    host = rb["host"]

    versions_resp = env.api.request("GET", f"/config-versions?site_id={site_id}")
    if versions_resp.status == 404:
        message = ""
        if isinstance(versions_resp.json, dict):
            message = (versions_resp.json.get("error") or {}).get("message", "")
        if "no route matches" in message or not versions_resp.json:
            raise SkipTest("config-versions API is not available on this build")
    data = env.expect_json(
        versions_resp, (200,), "GET /api/v1/config-versions?site_id=..."
    )
    if not isinstance(data, list):
        raise AssertionFailure(
            f"config-versions list expected JSON array: {short(data)}"
        )

    def latest_snapshot():
        resp = env.api.request("GET", f"/config-versions?site_id={site_id}")
        if resp.status != 200 or not isinstance(resp.json, list) or not resp.json:
            return None
        rows = [r for r in resp.json if isinstance(r, dict) and r.get("id") is not None]
        if not rows:
            return None
        return max(rows, key=lambda row: row["id"])

    snapshot = latest_snapshot()
    if snapshot is None:
        try:
            snapshot = wait_until(
                latest_snapshot,
                timeout=8,
                interval=0.5,
                description=f"config version snapshot for site {site_id}",
            )
        except AssertionFailure as exc:
            raise AssertionFailure(
                f"config-versions returned no snapshots after site creation: {exc}"
            ) from exc
    version_id = snapshot["id"]

    changed = dict(rb["payload"])
    changed["default_pool_id"] = rb["pools"][18102]
    update = env.api.request(
        "PUT", f"/sites/{site_id}/virtual-sites/{vsite_id}", changed
    )
    env.expect_json(update, (200,), "PUT virtual site default_pool_id")
    env.wait_backend(ROLLBACK_PORT, host, 18102, timeout=15)

    rollback = env.api.request(
        "POST", f"/config-versions/{version_id}/rollback", {}
    )
    if rollback.status == 404:
        message = ""
        if isinstance(rollback.json, dict):
            message = (rollback.json.get("error") or {}).get("message", "")
        if "no route matches" in message or not rollback.json:
            raise SkipTest("config rollback API is not available on this build")
    env.expect_json(rollback, (200,), f"POST /config-versions/{version_id}/rollback")
    env.wait_backend(
        ROLLBACK_PORT,
        host,
        18101,
        timeout=15,
        tls=False,
    )


def test_t25_apply_state_machine(ctx: Context):
    env = ctx.env
    env.require_feature()
    site, site_id, pool_id = create_site_with_pool(
        env, f"e2e-apply-{ctx.run_id}", APPLY_PORT, 18102
    )
    host = ctx.host("apply")
    env.create_vsite(
        site_id,
        vsite_payload("apply", pool_id, [{"type": "exact", "value": host}]),
    )
    detail = env.api.request("GET", f"/sites/{site_id}")
    detail_json = env.expect_json(detail, (200,), "GET /sites/{id} after create")
    state = (
        detail_json.get("listener_state")
        or (detail_json.get("site") or {}).get("listener_state")
    ) if isinstance(detail_json, dict) else None
    require_eq(
        state,
        "pending",
        f"new listener should be pending before apply (site id {site_id})",
    )
    require(
        not env.port_open(APPLY_PORT, timeout=0.5),
        f"port {APPLY_PORT} must not be bound before POST /apply",
    )
    apply_resp = env.api.request("POST", f"/sites/{site_id}/apply", {})
    data = env.expect_json(apply_resp, (202,), f"POST /sites/{site_id}/apply")
    require_eq(
        data.get("state"),
        "applying",
        f"apply response state: {short(data, 300)}",
    )
    generation = data.get("generation")
    require(
        isinstance(generation, str) and len(generation) > 0,
        f"apply response must carry a non-empty generation: {short(data, 300)}",
    )
    status = env.wait_apply_synced(site_id, timeout=30)
    ctx.add_note(f"apply generation={generation[:16]} listener_state=synced")
    env.wait_backend(APPLY_PORT, host, 18102, timeout=15)


def test_t26_match_ip_ranges_untrusted_xff(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = ctx.host("iprange")
    resp = env.request(
        MAIN_PORT,
        host,
        headers={"X-Forwarded-For": "10.1.1.1"},
    )
    expect_status(
        resp,
        404,
        "match_ip_ranges=10.0.0.0/8 must not trust spoofed X-Forwarded-For from "
        "127.0.0.1 on a site without trusted proxies",
    )


def test_t27_vsite_explicit_priority(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = f"a.pwild.{ctx.run_id}.test"
    resp = env.request(MAIN_PORT, host, path="/")
    expect_backend(resp, 18103, "wildcard priority 500 beats exact priority 100")


def test_t28_vsite_specificity_same_priority(ctx: Context):
    env = ctx.env
    get_main(ctx)
    host = f"a.swild.{ctx.run_id}.test"
    resp = env.request(MAIN_PORT, host, path="/")
    expect_backend(resp, 18102, "exact beats wildcard at equal priority")


def test_t29_vsite_waf_rule_isolated(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    site_id = main["site_id"]
    vsite_id = main["vsites"]["exact"]["id"]
    host = ctx.host("exact")
    other_host = f"x.wild.{ctx.run_id}.test"
    rule_id = None
    try:
        resp = env.api.request(
            "POST",
            f"/sites/{site_id}/rules",
            {
                "name": f"vsite-waf-block-{ctx.run_id}",
                "expression": 'http.request.uri.path contains "/vsite-blocked"',
                "action": "block",
                "mode": "block",
                "enabled": True,
                "severity": 3,
                "virtual_site_id": vsite_id,
            },
        )
        data = env.expect_json(resp, (200, 201), "create vsite-level WAF block rule")
        rule_id = extract_id(data, "vsite WAF rule")
        if isinstance(data, dict) and "virtual_site_id" in data:
            require_eq(
                data.get("virtual_site_id"),
                vsite_id,
                "vsite-level WAF rule must persist virtual_site_id",
            )
        blocked = env.wait_status(
            MAIN_PORT,
            host,
            403,
            path="/vsite-blocked",
            timeout=15,
            description="vsite-level WAF block rule applies to its virtual site",
        )
        expect_status(blocked, 403, "vsite-level WAF block")
        other = env.request(MAIN_PORT, other_host, path="/vsite-blocked")
        expect_backend(
            other,
            18102,
            "vsite-level WAF rule must not affect another virtual site",
            path="/vsite-blocked",
        )
    finally:
        if rule_id is not None:
            try:
                env.api.request("DELETE", f"/sites/{site_id}/rules/{rule_id}")
                env.wait_status(
                    MAIN_PORT,
                    host,
                    200,
                    path="/vsite-blocked",
                    timeout=12,
                    description="vsite WAF block rule removed",
                )
            except Exception:
                pass


def test_t30_vsite_ip_rule_isolated(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    site_id = main["site_id"]
    vsite_id = main["vsites"]["exact"]["id"]
    host = ctx.host("exact")
    other_host = f"x.wild.{ctx.run_id}.test"
    rule_id = None
    try:
        resp = env.api.request(
            "POST",
            f"/sites/{site_id}/ip-rules",
            {
                "name": f"vsite-ip-block-{ctx.run_id}",
                "ip_ranges": ["127.0.0.1/32"],
                "action": "block",
                "enabled": True,
                "virtual_site_id": vsite_id,
            },
        )
        data = env.expect_json(resp, (200, 201), "create vsite-level IP block rule")
        rule_id = extract_id(data, "vsite IP rule")
        if isinstance(data, dict) and "virtual_site_id" in data:
            require_eq(
                data.get("virtual_site_id"),
                vsite_id,
                "vsite-level IP rule must persist virtual_site_id",
            )
        blocked = env.wait_status(
            MAIN_PORT,
            host,
            403,
            timeout=15,
            description="vsite-level IP block rule applies to its virtual site",
        )
        expect_status(blocked, 403, "vsite-level IP block")
        other = env.request(MAIN_PORT, other_host, path="/")
        expect_backend(
            other,
            18102,
            "vsite-level IP rule must not affect another virtual site",
        )
    finally:
        if rule_id is not None:
            try:
                env.api.request(
                    "DELETE", f"/sites/{site_id}/ip-rules/{rule_id}"
                )
                env.wait_status(
                    MAIN_PORT,
                    host,
                    200,
                    timeout=12,
                    description="vsite IP block rule removed",
                )
            except Exception:
                pass


# ── API contract validation tests ───────────────────────────────────────────


def test_v01_vsite_validation_422(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    resp = env.api.request(
        "POST",
        f"/sites/{main['site_id']}/virtual-sites",
        vsite_payload(
            f"invalid-{ctx.run_id}",
            main["pools"][18101],
            [{"type": "regex", "value": "("}],
        ),
    )
    data = expect_error(resp, 422, "vhost.validation_failed", "invalid regex host")
    err = data.get("error") if isinstance(data, dict) else None
    details = err.get("details") if isinstance(err, dict) else None
    errors = details.get("errors") if isinstance(details, dict) else None
    require(
        isinstance(errors, list) and len(errors) > 0,
        f"422 vhost.validation_failed should include details.errors: {short(resp.text, 400)}",
    )


def test_v02_default_conflict_409(ctx: Context):
    env = ctx.env
    default = get_default(ctx)
    resp = env.api.request(
        "POST",
        f"/sites/{default['site_id']}/virtual-sites",
        vsite_payload(
            f"second-default-{ctx.run_id}",
            default["pool_id"],
            [],
            is_default=True,
            priority=0,
        ),
    )
    expect_error(resp, 409, "vhost.default_conflict", "second default virtual site")


def test_v03_duplicate_host_conflict_409(ctx: Context):
    env = ctx.env
    main = get_main(ctx)
    resp = env.api.request(
        "POST",
        f"/sites/{main['site_id']}/virtual-sites",
        vsite_payload(
            f"dup-host-{ctx.run_id}",
            main["pools"][18101],
            [{"type": "exact", "value": ctx.host("exact")}],
        ),
    )
    expect_error(resp, 409, "vhost.host_conflict", "duplicate exact host")


def test_v04_reserved_port_422(ctx: Context):
    env = ctx.env
    env.require_feature()
    resp = env.api.request(
        "POST",
        "/sites",
        {
            "name": f"e2e-reserved-{ctx.run_id}",
            "listen_addr": "127.0.0.1",
            "listen_port": env.admin_port,
            "protocol": "http",
            "target_tags": [],
            "status": "active",
            "unmatched_action": "not_found",
            "custom_response": {},
            "static_site": {},
            "socket_opts": {},
            "ip_acl_default": "allow",
        },
    )
    expect_error(
        resp,
        422,
        "site.port_reserved",
        f"control-plane port {env.admin_port} must be reserved",
    )


def _site_detail(env, site_id: str) -> dict:
    resp = env.api.request("GET", f"/sites/{site_id}")
    data = env.expect_json(resp, (200,), f"GET /sites/{site_id}")
    if isinstance(data, dict) and isinstance(data.get("site"), dict):
        return data["site"]
    return data


def _port_ids(site: dict) -> list:
    return [str(p.get("id")) for p in (site.get("ports") or []) if p.get("id")]


def test_t31_multi_port_site_lifecycle(ctx: Context):
    """A site can hold several listeners (one protocol each); edits stay pending until apply."""
    env = ctx.env
    run = ctx.run_id
    host = ctx.host("multi")
    payload = {
        "name": f"e2e-multi-{run}",
        "ports": [
            {"listen_addr": "127.0.0.1", "listen_port": MULTI_PORT_A, "protocol": "http"},
            {"listen_addr": "127.0.0.1", "listen_port": MULTI_PORT_B, "protocol": "http"},
        ],
        "target_tags": [],
        "status": "active",
        "unmatched_action": "not_found",
        "custom_response": {},
        "static_site": {},
        "socket_opts": {},
        "ip_acl_default": "allow",
    }
    resp = env.api.request("POST", "/sites", payload)
    data = env.expect_json(resp, (200, 201), "POST /sites multi-port")
    site_id = extract_id(data, "multi-port POST /sites")
    env.tracked_sites.append(site_id)
    site = data.get("site") if isinstance(data, dict) and isinstance(data.get("site"), dict) else data
    ports = site.get("ports") or []
    require_eq(len(ports), 2, f"multi-port create must return 2 ports: {short(site, 400)}")
    require_eq(site.get("listener_state"), "pending", "new multi-port site starts pending")
    for port in (MULTI_PORT_A, MULTI_PORT_B):
        require(
            not env.port_open(port, timeout=0.4),
            f"port {port} must not be open before apply",
        )
    pool_id = env.create_pool(site_id, "multi-pool")
    env.create_upstream(site_id, pool_id, "127.0.0.1:18101")
    vsite = env.create_vsite(
        site_id,
        vsite_payload("multi", pool_id, [{"type": "exact", "value": host}]),
    )
    env.apply_site(site_id)
    env.wait_backend(MULTI_PORT_A, host, 18101, timeout=20)
    env.wait_backend(MULTI_PORT_B, host, 18101, timeout=20)

    # Add a third port: pending keeps the old two listeners serving, the new one waits for apply.
    detail = _site_detail(env, site_id)
    old_ids = _port_ids(detail)
    require_eq(len(old_ids), 2, f"detail must expose 2 port ids: {short(detail, 400)}")
    add_payload = {
        "ports": [
            {"id": old_ids[0], "listen_addr": "127.0.0.1", "listen_port": MULTI_PORT_A, "protocol": "http"},
            {"id": old_ids[1], "listen_addr": "127.0.0.1", "listen_port": MULTI_PORT_B, "protocol": "http"},
            {"listen_addr": "127.0.0.1", "listen_port": MULTI_PORT_C, "protocol": "http"},
        ]
    }
    resp = env.api.request("PUT", f"/sites/{site_id}", add_payload)
    updated = env.expect_json(resp, (200, 201), "PUT /sites add third port")
    require_eq(updated.get("listener_state"), "pending", "adding a port must mark listener pending")
    require(
        not env.port_open(MULTI_PORT_C, timeout=0.4),
        f"port {MULTI_PORT_C} must wait for apply before opening",
    )
    env.wait_backend(MULTI_PORT_A, host, 18101, timeout=8)
    env.wait_backend(MULTI_PORT_B, host, 18101, timeout=8)
    env.apply_site(site_id)
    env.wait_backend(MULTI_PORT_C, host, 18101, timeout=20)

    # Remove the second port: it keeps serving until apply, then closes; A and C stay up.
    detail = _site_detail(env, site_id)
    ids = _port_ids(detail)
    require_eq(len(ids), 3, f"detail must expose 3 port ids after add: {short(detail, 400)}")
    keep_ids = []
    for p in detail.get("ports") or []:
        if int(p.get("listen_port") or 0) in (MULTI_PORT_A, MULTI_PORT_C):
            keep_ids.append(
                {"id": p["id"], "listen_addr": "127.0.0.1", "listen_port": int(p["listen_port"]), "protocol": "http"}
            )
    resp = env.api.request("PUT", f"/sites/{site_id}", {"ports": keep_ids})
    removed = env.expect_json(resp, (200, 201), "PUT /sites remove second port")
    require_eq(removed.get("listener_state"), "pending", "removing a port must mark listener pending")
    env.wait_backend(MULTI_PORT_B, host, 18101, timeout=8)
    env.apply_site(site_id)
    env.wait_port_closed(MULTI_PORT_B, timeout=15)
    env.wait_backend(MULTI_PORT_A, host, 18101, timeout=8)
    env.wait_backend(MULTI_PORT_C, host, 18101, timeout=8)

    # Validation: one protocol per port (http/https only) and duplicate ports in one request are rejected.
    bad_proto = env.api.request(
        "POST", "/sites",
        {"name": f"e2e-bad-proto-{run}", "listen_port": 18295, "protocol": "udp",
         "status": "active", "unmatched_action": "not_found", "custom_response": {},
         "static_site": {}, "socket_opts": {}, "ip_acl_default": "allow"},
    )
    require(bad_proto.status == 422, f"invalid protocol must be 422, got {bad_proto.status}: {bad_proto.describe(300)}")
    bad_ports = env.api.request(
        "POST", "/sites",
        {"name": f"e2e-bad-ports-{run}",
         "ports": [
             {"listen_addr": "127.0.0.1", "listen_port": 18295, "protocol": "http"},
             {"listen_addr": "127.0.0.1", "listen_port": 18295, "protocol": "https"},
         ],
         "status": "active", "unmatched_action": "not_found", "custom_response": {},
         "static_site": {}, "socket_opts": {}, "ip_acl_default": "allow"},
    )
    require(
        bad_ports.status in (409, 422),
        f"duplicate ports in one request must be 409/422, got {bad_ports.status}: {bad_ports.describe(300)}",
    )
    ctx.add_note("multi-port create/apply/add/remove + validation OK")


def test_t32_site_tree_endpoint(ctx: Context):
    """GET /sites/tree aggregates sites, their ports and their virtual sites."""
    env = ctx.env
    run = ctx.run_id
    host = ctx.host("tree")
    payload = {
        "name": f"e2e-tree-{run}",
        "ports": [
            {"listen_addr": "127.0.0.1", "listen_port": TREE_PORT_A, "protocol": "http"},
            {"listen_addr": "127.0.0.1", "listen_port": TREE_PORT_B, "protocol": "http"},
        ],
        "target_tags": [], "status": "active", "unmatched_action": "not_found",
        "custom_response": {}, "static_site": {}, "socket_opts": {}, "ip_acl_default": "allow",
    }
    resp = env.api.request("POST", "/sites", payload)
    data = env.expect_json(resp, (200, 201), "POST /sites tree fixture")
    site_id = extract_id(data, "tree POST /sites")
    env.tracked_sites.append(site_id)
    pool_id = env.create_pool(site_id, "tree-pool")
    vsite = env.create_vsite(
        site_id,
        vsite_payload("tree-vsite", pool_id, [{"type": "exact", "value": host}]),
    )
    resp = env.api.request("GET", "/sites/tree")
    tree = env.expect_json(resp, (200,), "GET /sites/tree")
    sites = tree.get("sites") if isinstance(tree, dict) else tree
    require(isinstance(sites, list) and len(sites) >= 1, f"/sites/tree must return a sites list: {short(tree, 300)}")
    node = next((s for s in sites if s.get("id") == site_id), None)
    require(node is not None, f"/sites/tree must contain site {site_id}: {short([s.get('id') for s in sites], 300)}")
    ports = sorted((int(p.get("listen_port") or 0), p.get("protocol")) for p in (node.get("ports") or []))
    require(
        ports == [(TREE_PORT_A, "http"), (TREE_PORT_B, "http")],
        f"/sites/tree ports for site {site_id}: got {ports}",
    )
    vsites = node.get("virtual_sites") or []
    my_vsite = next((v for v in vsites if v.get("id") == vsite["id"]), None)
    require(my_vsite is not None, f"/sites/tree must include vsite {vsite['id']}: {short(vsites, 400)}")
    require_eq(my_vsite.get("name"), "tree-vsite", "/sites/tree vsite name")
    hosts = my_vsite.get("hosts") or []
    require(
        any(isinstance(h, dict) and h.get("type") == "exact" and h.get("value") == host for h in hosts),
        f"/sites/tree vsite hosts must carry exact host {host!r}: {short(hosts, 300)}",
    )
    require("is_system" in node and "listener_state" in node, "/sites/tree node must expose status fields")
    system_nodes = [s for s in sites if s.get("is_system")]
    require(system_nodes, "/sites/tree must list system port sites")
    require(
        all(len(s.get("ports") or []) >= 1 for s in system_nodes),
        f"system sites in /sites/tree must expose their ports: {short(system_nodes, 400)}",
    )
    ctx.add_note(f"site-tree returned {len(sites)} sites, {len(vsites)} vsites for fixture")


# ── registry ────────────────────────────────────────────────────────────────


def all_cases():
    cases = [
        ("B01", "control plane /healthz and admin login", test_b01_health_and_login, "baseline"),
        ("B02", "existing/baseline site reachable through data plane", test_b02_baseline_site_reachable, "baseline"),
        ("B03", "echo backends 18101-18105 return expected JSON", test_b03_echo_backends_direct, "baseline"),
        ("T00", "default 80/443 system port sites exist", test_t00_default_system_sites, "site"),
        ("T01", "add port site -> apply; new port works and old port unaffected (concurrent loop)", test_t01_port_isolated_and_apply, "site"),
        ("T02", "port conflict returns 409 site.listener_conflict", test_t02_port_conflict_409, "site"),
        ("T03", "host exact hit + normalization; unknown host 404", test_t03_host_exact_hit_and_miss, "vhost"),
        ("T04", "wildcard matches one label only (a.b does not match)", test_t04_wildcard_single_label, "vhost"),
        ("T05", "Header equals condition (case-insensitive value)", test_t05_header_condition, "vhost"),
        ("T06", "Query condition", test_t06_query_condition, "vhost"),
        ("T07", "Cookie condition", test_t07_cookie_condition, "vhost"),
        ("T08", "Method condition", test_t08_method_condition, "vhost"),
        ("T09", "unmatched host returns 404", test_t09_unmatched_404, "vhost"),
        ("T10", "default virtual site fallback", test_t10_default_vsite_fallback, "vhost"),
        ("T11", "unmatched_action=custom_response status/body/header", test_t11_custom_response, "site"),
        ("T12", "site-level policy overrides vsite-level policy", test_t12_site_policy_overrides_vsite, "policy"),
        ("T13", "port-level IP blacklist and whitelist (ip_acl_default)", test_t13_port_ip_blacklist_whitelist, "policy"),
        ("T14", "static page served by mock location", test_t14_static_page, "vhost"),
        ("T15", "per-vsite certificates selected by SNI (CN/SAN)", test_t15_per_vsite_certificates, "tls"),
        ("T16", "route prefix with strip_prefix", test_t16_route_prefix_strip, "routes"),
        ("T17", "route exact with rewrite_path", test_t17_route_exact_rewrite, "routes"),
        ("T18", "route regex", test_t18_route_regex, "routes"),
        ("T19", "route priority and same-priority specificity", test_t19_route_priority_and_specificity, "routes"),
        ("T20", "route upstream_host override", test_t20_route_upstream_host, "routes"),
        ("T21", "route simulator agrees with runtime (10 fixtures)", test_t21_simulator_matches_runtime, "routes"),
        ("T22", "delete port site closes listener", test_t22_delete_port_closes_listener, "site"),
        ("T23", "legacy POST /sites {domain, upstream_address} compatibility", test_t23_legacy_api_compatibility, "compat"),
        ("T24", "config version rollback restores behaviour", test_t24_config_rollback, "config"),
        ("T25", "listener apply state machine (pending -> applying -> synced)", test_t25_apply_state_machine, "site"),
        ("T26", "vsite match_ip_ranges ignores untrusted X-Forwarded-For", test_t26_match_ip_ranges_untrusted_xff, "vhost"),
        ("T27", "vsite explicit priority beats specificity", test_t27_vsite_explicit_priority, "vhost"),
        ("T28", "vsite exact beats wildcard at equal priority", test_t28_vsite_specificity_same_priority, "vhost"),
        ("T29", "vsite-level WAF rule isolated to its virtual site", test_t29_vsite_waf_rule_isolated, "policy"),
        ("T30", "vsite-level IP rule isolated to its virtual site", test_t30_vsite_ip_rule_isolated, "policy"),
        ("T31", "multi-port site lifecycle (create/apply/add/remove/validation)", test_t31_multi_port_site_lifecycle, "site"),
        ("T32", "site tree endpoint aggregates ports and virtual sites", test_t32_site_tree_endpoint, "api"),
        ("V01", "invalid vsite spec returns 422 vhost.validation_failed", test_v01_vsite_validation_422, "api"),
        ("V02", "second default vsite returns 409 vhost.default_conflict", test_v02_default_conflict_409, "api"),
        ("V03", "duplicate exact host returns 409 vhost.host_conflict", test_v03_duplicate_host_conflict_409, "api"),
        ("V04", "control-plane port is reserved (422 site.port_reserved)", test_v04_reserved_port_422, "api"),
    ]
    return [TestCase(cid, name, func, group) for cid, name, func, group in cases]


def _https_get(port: int, sni: str, host_header: str):
    ctx = ssl._create_unverified_context()
    raw = socket.create_connection(("127.0.0.1", port), timeout=6)
    try:
        tls_sock = ctx.wrap_socket(raw, server_hostname=sni)
        request = (
            f"GET / HTTP/1.1\r\nHost: {host_header}\r\n"
            f"Connection: close\r\n\r\n"
        ).encode("ascii")
        tls_sock.sendall(request)
        chunks = []
        while True:
            data = tls_sock.recv(4096)
            if not data:
                break
            chunks.append(data)
        response = b"".join(chunks)
    except (OSError, ssl.SSLError) as exc:
        raise AssertionFailure(
            f"HTTPS request to 127.0.0.1:{port} SNI={sni} failed: {exc}"
        ) from exc
    finally:
        try:
            raw.close()
        except Exception:
            pass
    head, _, body = response.partition(b"\r\n\r\n")
    first = head.split(b"\r\n", 1)[0].decode("latin1", errors="replace")
    parts = first.split(" ")
    status = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 0
    return status, body.decode("utf-8", errors="replace")
