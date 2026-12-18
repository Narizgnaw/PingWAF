#!/usr/bin/env bash
# End-to-end smoke test for the PingWAF runtime container image.
#
# Usage:
#   scripts/ci/container_smoke.sh --image <image:tag> --db-url <postgres://...>
#
# What it does:
#   1. starts a tiny Python origin on 127.0.0.1:$SMOKE_ORIGIN_PORT that answers
#      every GET with "container-smoke-ok";
#   2. runs the image with --network host and starts the all-in-one server;
#   3. polls the control plane, logs in, checks the system sites and the site
#      tree, creates a port site (127.0.0.1:$SMOKE_PROXY_PORT) with a pool,
#      upstream and virtual site, applies it and waits for "synced";
#   4. fetches the site through the data plane and checks the origin response;
#   5. checks the embedded console HTML is served;
#   6. prints diagnostics on failure and a one-line JSON summary on success.
#
# Environment:
#   SMOKE_ADMIN_EMAIL     default admin@pingwaf.local
#   SMOKE_ADMIN_PASSWORD  admin password (random when not supplied)
#   SMOKE_ORIGIN_PORT     host origin port (default 18201)
#   SMOKE_PROXY_PORT      data-plane site port (default 18090)
#
# The control plane's admin listener (9080) answers /healthz over plain HTTP.
# When --tls-enabled true is in effect the same listener terminates TLS and
# 308-redirects every other plaintext request to https, so the admin requests
# below use http://127.0.0.1:9080 with `curl -L -k`: they follow that redirect
# to the self-signed HTTPS endpoint transparently and also work unchanged if
# the control plane is served over plain HTTP.
set -euo pipefail

IMAGE=""
DB_URL=""

usage() {
    sed -n '2,28p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "container_smoke.sh: $*" >&2
    exit 1
}

while [ $# -gt 0 ]; do
    case "$1" in
        --image)
            [ $# -ge 2 ] || die "--image needs a value"
            IMAGE="$2"; shift 2 ;;
        --image=*)
            IMAGE="${1#*=}"; shift ;;
        --db-url)
            [ $# -ge 2 ] || die "--db-url needs a value"
            DB_URL="$2"; shift 2 ;;
        --db-url=*)
            DB_URL="${1#*=}"; shift ;;
        -h|--help)
            usage; exit 0 ;;
        *)
            die "unknown argument: $1 (try --help)" ;;
    esac
done

[ -n "$IMAGE" ] || die "--image is required"
[ -n "$DB_URL" ] || die "--db-url is required"

command -v docker >/dev/null 2>&1 || die "docker is required to run the container smoke test"
command -v python3 >/dev/null 2>&1 || die "python3 is required"
command -v curl >/dev/null 2>&1 || die "curl is required"

CONTAINER_NAME="pingwaf-ci-smoke"
SMOKE_ADMIN_EMAIL="${SMOKE_ADMIN_EMAIL:-admin@pingwaf.local}"
SMOKE_ORIGIN_PORT="${SMOKE_ORIGIN_PORT:-18201}"
SMOKE_PROXY_PORT="${SMOKE_PROXY_PORT:-18090}"
ADMIN_BASE="http://127.0.0.1:9080"
API_BASE="$ADMIN_BASE/api/v1"
SMOKE_HOST="container.smoke.test"

if [ -z "${SMOKE_ADMIN_PASSWORD:-}" ]; then
    # Fresh databases accept this generated password for the seeded admin and
    # force a rotation on first login (handled below).
    SMOKE_ADMIN_PASSWORD="$(python3 -c 'import secrets; print(secrets.token_urlsafe(18) + "Aa1!")')"
fi
JWT_SECRET="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
SECRET_KEY="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/pingwaf-container-smoke.XXXXXX")"
ORIGIN_PID=""
TOKEN=""
SITE_ID=""
LAST_RESPONSE="$WORK_DIR/last_response.json"
CHECKS=0

cleanup() {
    set +e
    if [ -n "$ORIGIN_PID" ]; then
        kill "$ORIGIN_PID" >/dev/null 2>&1
        wait "$ORIGIN_PID" 2>/dev/null
    fi
    docker rm -f "$CONTAINER_NAME" >/dev/null 2>&1
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT

# ── JSON helpers (python3; no jq dependency) ────────────────────────────────
cat > "$WORK_DIR/jsonq.py" <<'PY'
#!/usr/bin/env python3
"""Tiny JSON helper for container_smoke.sh (stdlib only)."""
import json
import sys


def walk(data, path):
    cur = data
    for part in path.split("."):
        if isinstance(cur, list):
            cur = cur[int(part)]
        elif isinstance(cur, dict):
            cur = cur[part]
        else:
            raise KeyError(path)
    return cur


def emit(value):
    if isinstance(value, bool):
        print("true" if value else "false")
    elif value is None:
        print("null")
    elif isinstance(value, (dict, list)):
        print(json.dumps(value))
    else:
        print(value)


def main():
    mode = sys.argv[1]

    if mode == "json_string":
        print(json.dumps(sys.argv[2]))
        return

    if mode == "summary":
        payload = {
            "ok": True,
            "checks": int(sys.argv[2]),
            "site_id": sys.argv[3],
            "image": sys.argv[4],
        }
        print(json.dumps(payload, separators=(",", ":")))
        return

    try:
        data = json.load(sys.stdin)
    except Exception as exc:  # noqa: BLE001
        print(f"invalid JSON: {exc}", file=sys.stderr)
        sys.exit(2)

    if mode == "get":
        try:
            emit(walk(data, sys.argv[2]))
        except (KeyError, IndexError, TypeError, ValueError):
            sys.exit(3)
        return

    if mode == "id":
        candidates = [data] if isinstance(data, dict) else []
        if isinstance(data, dict):
            for key in ("item", "site", "pool", "virtual_site", "upstream"):
                if isinstance(data.get(key), dict):
                    candidates.append(data[key])
        for candidate in candidates:
            value = candidate.get("id")
            if isinstance(value, str) and value:
                print(value)
                return
        sys.exit(3)

    if mode == "has_system_site":
        items = data.get("items") if isinstance(data, dict) else data
        if not isinstance(items, list):
            sys.exit(2)
        for site in items:
            if not isinstance(site, dict):
                continue
            if site.get("is_system") is True:
                print("true")
                return
            ports = site.get("ports") or []
            for port in ports:
                if isinstance(port, dict) and port.get("listen_port") in (80, 443):
                    print("true")
                    return
            if site.get("listen_port") in (80, 443):
                print("true")
                return
        print("false")
        return

    if mode == "apply_state":
        if not isinstance(data, dict):
            sys.exit(2)
        state = data.get("listener_state") or data.get("state") or ""
        print(state)
        return

    if mode == "tree_ok":
        if not isinstance(data, dict) or not isinstance(data.get("sites"), list):
            sys.exit(2)
        print("true")
        return

    sys.exit(64)


if __name__ == "__main__":
    main()
PY

jsonq() {
    python3 "$WORK_DIR/jsonq.py" "$@"
}

# ok <description>: record a passed assertion.
ok() {
    CHECKS=$((CHECKS + 1))
    echo "[smoke] ok $CHECKS: $1"
}

# fail <description>: dump container/origin diagnostics and exit 1.
fail() {
    echo "[smoke] FAIL: $*" >&2
    if [ -s "$LAST_RESPONSE" ]; then
        echo "--- last API response (truncated) ---" >&2
        head -c 2000 "$LAST_RESPONSE" >&2 || true
        echo >&2
    fi
    if [ -s "$WORK_DIR/origin.log" ]; then
        echo "--- origin log (tail) ---" >&2
        tail -n 20 "$WORK_DIR/origin.log" >&2 || true
    fi
    echo "--- docker logs --tail 150 $CONTAINER_NAME ---" >&2
    docker logs --tail 150 "$CONTAINER_NAME" >&2 || true
    exit 1
}

# api <method> <path> [json-body]: sets API_STATUS and writes the body to
# $LAST_RESPONSE. Uses -sS (not -f) so non-2xx bodies stay available for
# diagnostics; callers assert the status themselves.
API_STATUS=""
api() {
    local method="$1"
    local path="$2"
    local body="${3:-}"
    local -a auth=()
    if [ -n "$TOKEN" ]; then
        auth=(-H "Authorization: Bearer $TOKEN")
    fi
    local code
    if [ -n "$body" ]; then
        code="$(curl -sS -L -k --location-trusted --max-time 20 -o "$LAST_RESPONSE" -w '%{http_code}' \
            -X "$method" -H "Content-Type: application/json" \
            ${auth[@]+"${auth[@]}"} --data-binary "$body" "$API_BASE$path")" \
            || fail "$method $path: curl failed"
    else
        code="$(curl -sS -L -k --location-trusted --max-time 20 -o "$LAST_RESPONSE" -w '%{http_code}' \
            -X "$method" ${auth[@]+"${auth[@]}"} "$API_BASE$path")" \
            || fail "$method $path: curl failed"
    fi
    API_STATUS="$code"
}

expect_status() {
    local what="$1"
    shift
    local allowed="$*"
    local s
    for s in $allowed; do
        if [ "$API_STATUS" = "$s" ]; then
            return 0
        fi
    done
    fail "$what: unexpected HTTP $API_STATUS (allowed: $allowed)"
}

# ── 1. Host origin server ───────────────────────────────────────────────────
cat > "$WORK_DIR/origin.py" <<'PY'
#!/usr/bin/env python3
"""Minimal origin for the container smoke test: any GET returns a fixed token."""
import http.server
import socketserver
import sys

PORT = int(sys.argv[1])
BODY = b"container-smoke-ok"


class Handler(http.server.BaseHTTPRequestHandler):
    def _respond(self, with_body=True):
        self.send_response(200)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(BODY)))
        self.end_headers()
        if with_body:
            self.wfile.write(BODY)

    def do_GET(self):
        self._respond(True)

    def do_HEAD(self):
        self._respond(False)

    def log_message(self, fmt, *args):
        sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % args))


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


Server(("127.0.0.1", PORT), Handler).serve_forever()
PY

echo "[smoke] starting origin on 127.0.0.1:$SMOKE_ORIGIN_PORT"
python3 "$WORK_DIR/origin.py" "$SMOKE_ORIGIN_PORT" > "$WORK_DIR/origin.log" 2>&1 &
ORIGIN_PID=$!

origin_ready=""
for _ in $(seq 1 30); do
    if ! kill -0 "$ORIGIN_PID" >/dev/null 2>&1; then
        break
    fi
    if curl -fsS -m 2 "http://127.0.0.1:$SMOKE_ORIGIN_PORT/" 2>/dev/null | grep -q "container-smoke-ok"; then
        origin_ready="yes"
        break
    fi
    sleep 0.3
done
[ -n "$origin_ready" ] || fail "host origin did not start on 127.0.0.1:$SMOKE_ORIGIN_PORT"
ok "host origin answers container-smoke-ok on 127.0.0.1:$SMOKE_ORIGIN_PORT"

# ── 2. Start the container ──────────────────────────────────────────────────
docker rm -f "$CONTAINER_NAME" >/dev/null 2>&1 || true

echo "[smoke] starting container from $IMAGE"
if ! docker run -d --network host --name "$CONTAINER_NAME" --cap-add=NET_BIND_SERVICE \
    -e "PINGWAF_DB_URL=$DB_URL" \
    -e "PINGWAF_ADMIN_EMAIL=$SMOKE_ADMIN_EMAIL" \
    -e "PINGWAF_ADMIN_PASSWORD=$SMOKE_ADMIN_PASSWORD" \
    -e "PINGWAF_JWT_SECRET=$JWT_SECRET" \
    -e "PINGWAF_SECRET_KEY=$SECRET_KEY" \
    -e "PINGWAF_ALLOW_REGISTRATION=false" \
    -e "PINGWAF_MODE=all-in-one" \
    -e "PINGWAF_LISTEN_HTTP_ADDR=127.0.0.1:18080" \
    -e "PINGWAF_LISTEN_HTTPS_ADDR=127.0.0.1:18443" \
    -e "PINGWAF_ADMIN_ADDR=0.0.0.0:9080" \
    -e "PINGWAF_GRPC_ADDR=0.0.0.0:9090" \
    -e "PINGWAF_CACHE_DIR=/var/lib/pingwaf/cache" \
    -e "PINGWAF_TLS_ENABLED=true" \
    -e "PINGWAF_TLS_SANS=localhost,127.0.0.1" \
    "$IMAGE" all-in-one \
        --admin-addr 0.0.0.0:9080 \
        --grpc-addr 0.0.0.0:9090 \
        --cache-dir /var/lib/pingwaf/cache \
        --tls-enabled true \
        --tls-sans localhost,127.0.0.1 >/dev/null; then
    fail "docker run failed for image $IMAGE"
fi

# ── 3. Wait for the control plane ───────────────────────────────────────────
echo "[smoke] waiting for $ADMIN_BASE/healthz (up to 90s)"
healthy=""
for _ in $(seq 1 90); do
    if curl -fsS -m 3 "$ADMIN_BASE/healthz" >/dev/null 2>&1; then
        healthy="yes"
        break
    fi
    if [ "$(docker inspect -f '{{.State.Running}}' "$CONTAINER_NAME" 2>/dev/null || echo false)" != "true" ]; then
        fail "container exited before /healthz became healthy"
    fi
    sleep 1
done
if [ -z "$healthy" ]; then
    fail "control plane /healthz not ready within 90s"
fi
ok "control plane /healthz is ready (http://127.0.0.1:9080)"

# ── 4. Login (handle the forced first-login password rotation) ──────────────
login_payload() {
    local email_json password_json
    email_json="$(jsonq json_string "$SMOKE_ADMIN_EMAIL")"
    password_json="$(jsonq json_string "$1")"
    printf '{"email":%s,"password":%s}' "$email_json" "$password_json"
}

api POST "/auth/login" "$(login_payload "$SMOKE_ADMIN_PASSWORD")"
expect_status "POST /auth/login" 200
TOKEN="$(jsonq get access_token < "$LAST_RESPONSE" 2>/dev/null || true)"
[ -n "$TOKEN" ] || fail "POST /auth/login returned no access_token"

must_change="$(jsonq get user.must_change_password < "$LAST_RESPONSE" 2>/dev/null || echo false)"
if [ "$must_change" = "true" ]; then
    echo "[smoke] admin must change password on first login; rotating"
    rotated_password="${SMOKE_ADMIN_PASSWORD}-rotated"
    change_body="$(printf '{"current_password":%s,"new_password":%s}' \
        "$(jsonq json_string "$SMOKE_ADMIN_PASSWORD")" \
        "$(jsonq json_string "$rotated_password")")"
    api PUT "/auth/password" "$change_body"
    expect_status "PUT /auth/password" 200 204
    SMOKE_ADMIN_PASSWORD="$rotated_password"
    TOKEN=""
    api POST "/auth/login" "$(login_payload "$SMOKE_ADMIN_PASSWORD")"
    expect_status "POST /auth/login (after rotation)" 200
    TOKEN="$(jsonq get access_token < "$LAST_RESPONSE" 2>/dev/null || true)"
    [ -n "$TOKEN" ] || fail "login after password rotation returned no access_token"
fi
ok "admin login issued an access token"

# ── 5. System sites and site tree ───────────────────────────────────────────
api GET "/sites?page=1&page_size=200"
expect_status "GET /sites" 200
has_system="$(jsonq has_system_site < "$LAST_RESPONSE" 2>/dev/null || true)"
[ "$has_system" = "true" ] || fail "GET /sites did not include a system site (is_system=true or port 80/443)"
ok "GET /sites includes system port site(s)"

api GET "/sites/tree"
expect_status "GET /sites/tree" 200
tree_ok="$(jsonq tree_ok < "$LAST_RESPONSE" 2>/dev/null || true)"
[ "$tree_ok" = "true" ] || fail "GET /sites/tree did not return a sites list"
ok "GET /sites/tree returns 200 JSON"

# ── 6. Create a port site with pool, upstream and virtual site ──────────────
site_body="$(cat <<JSON
{
  "name": "container-smoke-site",
  "ports": [
    {"listen_addr": "127.0.0.1", "listen_port": $SMOKE_PROXY_PORT, "protocol": "http"}
  ],
  "status": "active",
  "unmatched_action": "not_found",
  "custom_response": {},
  "static_site": {},
  "socket_opts": {},
  "ip_acl_default": "allow"
}
JSON
)"
api POST "/sites" "$site_body"
expect_status "POST /sites" 200 201
SITE_ID="$(jsonq id < "$LAST_RESPONSE" 2>/dev/null || true)"
[ -n "$SITE_ID" ] || fail "POST /sites returned no id"
ok "created site container-smoke-site ($SITE_ID) on 127.0.0.1:$SMOKE_PROXY_PORT"

api POST "/sites/$SITE_ID/upstream-pools" '{"name":"smoke-pool","lb_algorithm":"round_robin"}'
expect_status "POST /sites/$SITE_ID/upstream-pools" 200 201
POOL_ID="$(jsonq id < "$LAST_RESPONSE" 2>/dev/null || true)"
[ -n "$POOL_ID" ] || fail "POST upstream-pools returned no id"
ok "created upstream pool smoke-pool"

upstream_body="$(printf '{"address":"127.0.0.1:%s","weight":1,"tls":false,"pool_id":"%s"}' \
    "$SMOKE_ORIGIN_PORT" "$POOL_ID")"
api POST "/sites/$SITE_ID/upstreams" "$upstream_body"
expect_status "POST /sites/$SITE_ID/upstreams" 200 201
ok "created upstream 127.0.0.1:$SMOKE_ORIGIN_PORT in pool"

vsite_body="$(cat <<JSON
{
  "name": "smoke-vsite",
  "remark": "",
  "enabled": true,
  "priority": 100,
  "is_default": false,
  "hosts": [{"type": "exact", "value": "$SMOKE_HOST"}],
  "match_headers": [],
  "match_query": [],
  "match_cookies": [],
  "match_methods": [],
  "match_ip_ranges": [],
  "default_pool_id": "$POOL_ID",
  "static_site": {},
  "settings": {}
}
JSON
)"
api POST "/sites/$SITE_ID/virtual-sites" "$vsite_body"
expect_status "POST /sites/$SITE_ID/virtual-sites" 200 201
ok "created virtual site for host $SMOKE_HOST"

# ── 7. Apply and wait for the listener to sync ──────────────────────────────
api POST "/sites/$SITE_ID/apply" '{}'
expect_status "POST /sites/$SITE_ID/apply" 200 202

apply_state=""
for _ in $(seq 1 60); do
    api GET "/sites/$SITE_ID/apply-status"
    expect_status "GET /sites/$SITE_ID/apply-status" 200
    apply_state="$(jsonq apply_state < "$LAST_RESPONSE" 2>/dev/null || true)"
    case "$apply_state" in
        synced|applied) break ;;
        failed) fail "listener apply failed: $(cat "$LAST_RESPONSE")" ;;
        *) sleep 0.5 ;;
    esac
done
case "$apply_state" in
    synced|applied) ;;
    *) fail "timed out waiting for apply-status synced (last state: '${apply_state:-unknown}')" ;;
esac
ok "site apply reached listener_state=$apply_state"

# ── 8. Fetch through the data plane ─────────────────────────────────────────
proxy_body=""
proxy_ok=""
for _ in $(seq 1 20); do
    if proxy_body="$(curl -sS -m 5 -H "Host: $SMOKE_HOST" "http://127.0.0.1:$SMOKE_PROXY_PORT/" 2>/dev/null)"; then
        if printf '%s' "$proxy_body" | grep -q "container-smoke-ok"; then
            proxy_ok="yes"
            break
        fi
    fi
    sleep 0.5
done
if [ -z "$proxy_ok" ]; then
    fail "proxy at 127.0.0.1:$SMOKE_PROXY_PORT (Host: $SMOKE_HOST) did not return container-smoke-ok; last body: ${proxy_body:-<empty>}"
fi
ok "data plane proxies Host: $SMOKE_HOST to the origin (container-smoke-ok)"

# ── 9. Embedded console HTML ────────────────────────────────────────────────
console_html="$(curl -fsS -L -k -m 5 "$ADMIN_BASE/" 2>/dev/null || true)"
if ! printf '%s' "$console_html" | grep -qiE '<!doctype html|PingWAF'; then
    fail "control plane / did not return the console HTML"
fi
ok "control plane serves the embedded console HTML"

# ── 10. Summary ─────────────────────────────────────────────────────────────
summary="$(jsonq summary "$CHECKS" "$SITE_ID" "$IMAGE")"
echo "$summary"
exit 0
