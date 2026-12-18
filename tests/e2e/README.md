# Port-site / virtual-site E2E (Python 3 stdlib)

REST + data-plane acceptance suite for the **site = port listener** and
**virtual site** feature. It drives the real control-plane REST API and sends
real HTTP/HTTPS requests through the real data plane; it does not touch the
admin UI.

The repository already has a Playwright browser suite under `e2e/` (which
deliberately never calls the REST API). Per the feature contract §7, this
Python suite lives in `tests/e2e/` so its stdlib-only harness does not mix with
the Node/Playwright tooling.

## Layout

| File | Purpose |
| --- | --- |
| `run.py` | CLI runner: starts/stops the harness, applies `--filter`, prints PASS/FAIL/SKIP summary, exits non-zero on failure |
| `cases.py` | Acceptance matrix `B01`–`B03`, `T00`–`T28`, `V01`–`V04` and fixtures |
| `environment.py` | Self-start `pingwaf all-in-one` (independent ports/cache/log dirs) or attach to an external control plane; API/apply/data-plane helpers |
| `client.py` | REST client and raw Host-aware HTTP/TLS data-plane client |
| `echo_backend.py` | Five threaded echo origins on `127.0.0.1:18101-18105` returning JSON (`backend`, `host`, `method`, `path`, `query`, `headers`) |
| `common.py` | Assertions, polling, PASS/FAIL result types |

Only the Python 3 standard library is used. `openssl` (CLI) is required for
the per-vsite certificate test (`T15`); the test is reported SKIP if it is not
installed.

## Run against an already running environment

Use an env file so the admin password does not appear in `ps` or shell history.
The local test environment file has `PINGWAF_ADMIN_EMAIL`,
`PINGWAF_ADMIN_PASSWORD` and `PINGWAF_DB_URL`:

```bash
cd <repo>
python3 tests/e2e/run.py \
  --base-url https://127.0.0.1:19080 \
  --env-file /mnt/e/PINGWAF/07-测试验证/testenv/testenv.env \
  --data-http 127.0.0.1:18080 \
  --data-https 127.0.0.1:18443
```

Credentials can alternatively be passed with `E2E_ADMIN_PASSWORD` /
`PINGWAF_ADMIN_PASSWORD` (and `--admin-email`). Never put a password in a
committed file.

Filter to a subset (substring match on id, or id prefix for one-letter
filters; `--filter` may be repeated or comma-separated):

```bash
# baseline only
python3 tests/e2e/run.py ... --filter B
# one case
python3 tests/e2e/run.py ... --filter T01
# list all cases
python3 tests/e2e/run.py --list
```

## Self-start an independent all-in-one instance

When `--binary` is given the runner starts `pingwaf all-in-one` on its own
ports with its own cache/log/data directory (defaults shown):

| Setting | Default |
| --- | --- |
| admin (HTTPS REST) | `127.0.0.1:19180` |
| gRPC | `127.0.0.1:19290` |
| data-plane HTTP | `127.0.0.1:18180` |
| data-plane HTTPS | `127.0.0.1:18543` |

```bash
E2E_ADMIN_PASSWORD='<throwaway-password>' \
python3 tests/e2e/run.py \
  --binary target/debug/pingwaf \
  --db-url postgres://pingwaf:pingwaf@localhost:5432/pingwaf_e2e \
  --admin-email admin@pingwaf.local
```

Use a **separate throwaway database** (for example `pingwaf_e2e`) so the suite
does not share rows with another running instance. Without `--work-dir` a
temporary directory is created; it is kept and printed when a test fails, and
removed on success. Pass `--keep-work-dir` to always keep it. On a fresh
database the seeded admin may require a password change; the client handles
that in memory.

Other useful flags: `--admin-port`, `--grpc-port`, `--http-port`,
`--https-port`, `--data-http`, `--data-https`, `--work-dir`, `--filter`,
`--list`.

The suite creates all test resources with a per-run random suffix
(`<name>.<run-id>.test`) and deletes created sites in its `finally` block.

## Test matrix

| ID | Covers |
| --- | --- |
| `B01` | `/healthz` + admin login |
| `B02` | existing `test.local` site reachable (or legacy site on a fresh DB) |
| `B03` | echo origins 18101–18105 return expected JSON |
| `T00` | default system sites `80/http` + `443/https` exist (`is_system=true`) |
| `T01` | add port site → apply; new port works while concurrent requests to the old port stay at ≥99% success |
| `T02` | duplicate `(addr, port)` → `409 site.listener_conflict` with conflicting site id |
| `T03` | exact Host hit, uppercase/`:port`/trailing-dot normalization, miss → 404 |
| `T04` | wildcard matches exactly one label (`a.b.zone` and apex do not match) |
| `T05`–`T08` | Header (`equals`, case-insensitive), Query, Cookie, Method conditions |
| `T09` | unmatched host → 404 (never proxied) |
| `T10` | `is_default` virtual site fallback |
| `T11` | `unmatched_action=custom_response` status/body/header/content-type |
| `T12` | site-level IP block overrides vsite-level allow (two-level policy priority) |
| `T13` | port-level IP blacklist and `ip_acl_default=deny` + allow whitelist |
| `T14` | static page (`static_site.index_html`) served without hitting origin |
| `T15` | per-vsite certificates selected by SNI (`openssl s_client`, CN/SAN; API check + HTTPS request) |
| `T16`–`T18` | route `prefix` + `strip_prefix`, `exact` + `rewrite_path`, `regex` |
| `T19` | route explicit priority and same-priority longest-prefix specificity |
| `T20` | route `upstream_host` override seen by origin |
| `T21` | simulator output agrees with actual routing across 10 fixtures |
| `T22` | delete port site → listener port closes (apply from a surviving site) |
| `T23` | legacy `POST /sites {domain, upstream_address}` compatibility |
| `T24` | config version rollback restores previous routing (SKIP if rollback API absent) |
| `T25` | listener apply state machine: `pending` → 202 `applying` + `generation` → `synced` |
| `T26` | vsite `match_ip_ranges` ignores spoofed `X-Forwarded-For` when proxy is untrusted |
| `T27`–`T28` | virtual-site explicit priority beats specificity; exact beats wildcard at equal priority |
| `V01` | invalid vsite (bad regex) → `422 vhost.validation_failed` with `details.errors` |
| `V02` | second `is_default` vsite → `409 vhost.default_conflict` |
| `V03` | duplicate exact Host → `409 vhost.host_conflict` |
| `V04` | control-plane port is reserved → `422 site.port_reserved` |

## Behaviour on an older build

The suite detects the new API surface at startup (`GET /api/v1/sites` fields
plus `.../virtual-sites` route). On a build without the feature, `B*` baseline
cases still pass and the feature cases report one readable `FAIL` line each
(for example `fixture 'main' setup failed: new port-site/virtual-site API is
not available on this build: ...`). The run exits with status `1`. No traceback
is emitted for missing features. `T24` is SKIP only when the rollback API itself
is absent while the rest of the new API is present.

## Exit codes

- `0` — all selected tests passed (SKIP allowed)
- `1` — at least one selected test failed
- `2` — invariant/fatal setup error (cannot bind echo port, cannot reach/login
  to control plane, invalid `--filter`)

## CI

`.github/workflows/port-sites-e2e.yml` runs on pull requests, pushes to `main`
and `workflow_dispatch` with path filters. It starts PostgreSQL, builds `web/`
and `pingwaf --features=full`, runs `pingwaf-vhost` unit tests when that crate
exists, runs `pingwaf-server --features full` tests against
`PINGWAF_TEST_DB_URL`, then self-starts the built binary against a dedicated
`pingwaf_e2e` database and executes this script. E2E logs are uploaded as an
artifact when available.
