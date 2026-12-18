#!/usr/bin/env python3
"""Runner for the PingWAF port-site / virtual-site end-to-end suite.

Examples:
  # against an already-running control plane (credentials via env file)
  python3 tests/e2e/run.py --base-url https://127.0.0.1:19080 \
      --env-file /path/to/testenv.env

  # self-start an all-in-one instance on independent ports
  E2E_ADMIN_PASSWORD=... python3 tests/e2e/run.py \
      --binary target/debug/pingwaf --db-url postgres://...

Use --filter to run a subset (substring match on id/name/group). Exit code is
non-zero when any selected test fails; skipped tests do not fail the run.
"""

from __future__ import annotations

import argparse
import os
import secrets
import shutil
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

from cases import Context, all_cases  # noqa: E402
from common import AssertionFailure, SkipTest, Result, format_exception, short  # noqa: E402
from echo_backend import EchoCluster  # noqa: E402
from environment import TestEnvironment, load_env_file  # noqa: E402


def parse_args(argv):
    parser = argparse.ArgumentParser(
        description="PingWAF port-site / virtual-site end-to-end tests"
    )
    parser.add_argument("--base-url", help="control plane base URL (external mode)")
    parser.add_argument("--admin-email")
    parser.add_argument(
        "--admin-password",
        help="admin password (prefer --env-file or E2E_ADMIN_PASSWORD)",
    )
    parser.add_argument(
        "--env-file",
        help="KEY=VALUE file (e.g. local testenv.env) supplying admin email/password/DB URL",
    )
    parser.add_argument(
        "--binary",
        help="pingwaf binary to self-start (all-in-one); enables self-start mode",
    )
    parser.add_argument("--db-url", help="PostgreSQL URL for self-start mode")
    parser.add_argument("--admin-port", type=int, default=19180)
    parser.add_argument("--grpc-port", type=int, default=19290)
    parser.add_argument("--http-port", type=int, default=18180)
    parser.add_argument("--https-port", type=int, default=18543)
    parser.add_argument(
        "--data-http",
        help="existing data-plane HTTP address for external mode (default 127.0.0.1:18080)",
    )
    parser.add_argument(
        "--data-https",
        help="existing data-plane HTTPS address for external mode (default 127.0.0.1:18443)",
    )
    parser.add_argument("--work-dir", help="directory for cache/logs/data (self-start mode)")
    parser.add_argument(
        "--keep-work-dir",
        action="store_true",
        help="keep the auto-created work directory even on success",
    )
    parser.add_argument(
        "--filter",
        action="append",
        default=[],
        help="run only tests whose id/name/group contains this substring; may repeat or comma-separate",
    )
    parser.add_argument("--list", action="store_true", help="list tests and exit")
    return parser.parse_args(argv)


def expand_filters(values):
    filters = []
    for value in values:
        for part in value.split(","):
            part = part.strip()
            if part:
                filters.append(part)
    return filters


def main(argv=None) -> int:
    args = parse_args(argv if argv is not None else sys.argv[1:])
    cases = all_cases()
    filters = expand_filters(args.filter)

    if args.list:
        for case in cases:
            print(f"{case.id:4} [{case.group}] {case.name}")
        return 0

    selected = [case for case in cases if case.matches(filters)]
    if not selected:
        print(f"ERROR: --filter {filters!r} matched no tests", file=sys.stderr)
        print("Available test ids: " + ", ".join(c.id for c in cases), file=sys.stderr)
        return 2

    env_file_values = {}
    if args.env_file:
        try:
            env_file_values = load_env_file(args.env_file)
        except OSError as exc:
            print(f"FATAL: cannot read --env-file {args.env_file}: {exc}", file=sys.stderr)
            return 2

    run_id = secrets.token_hex(3)
    echo = EchoCluster()
    env = None
    ctx = None
    results = []
    fatal = None

    try:
        try:
            echo.start()
            env = TestEnvironment(args, env_file_values)
            env.start()
        except Exception as exc:  # noqa: BLE001 - fatal setup
            fatal = f"{type(exc).__name__}: {exc}"
            print(f"FATAL: {fatal}", file=sys.stderr)
            return 2

        mode = (
            f"self-start binary={args.binary}"
            if env.self_start
            else f"external {env.base_url}"
        )
        print("PingWAF port-sites E2E")
        print(f"  mode: {mode}")
        print(
            f"  data-plane baseline ports: http=127.0.0.1:{env.default_http_port} "
            f"https=127.0.0.1:{env.default_https_port}"
        )
        print(
            f"  admin port: {env.admin_port}; run id: {run_id}; "
            f"tests: {len(selected)}"
        )
        print("")

        ctx = Context(env, echo, run_id, args)
        for case in selected:
            ctx.notes.clear()
            started = time.monotonic()
            status = "PASS"
            message = ""
            try:
                case.func(ctx)
            except SkipTest as exc:
                status = "SKIP"
                message = str(exc)
            except AssertionFailure as exc:
                status = "FAIL"
                message = str(exc)
            except Exception as exc:  # noqa: BLE001 - report unexpected harness errors
                status = "FAIL"
                message = format_exception(exc)
            duration = time.monotonic() - started
            notes = list(ctx.notes)
            ctx.notes.clear()
            result = Result(case, status, message, duration)
            results.append(result)
            print(f"[{status}] {case.id} {case.name} ({duration:.2f}s)")
            for note in notes:
                print(f"       note: {note}")
            if message:
                for line in message.splitlines():
                    print(f"       {line}")
    finally:
        cleanup_errors = []
        if env is not None:
            try:
                cleanup_errors = env.cleanup()
            except Exception as exc:  # noqa: BLE001
                cleanup_errors = [f"cleanup failed: {exc}"]
            try:
                env.stop()
            except Exception as exc:  # noqa: BLE001
                cleanup_errors.append(f"stop failed: {exc}")
        try:
            echo.stop()
        except Exception:
            pass
        if ctx is not None:
            try:
                ctx.cleanup()
            except Exception as exc:  # noqa: BLE001
                cleanup_errors.append(f"temp dir cleanup failed: {exc}")
        if cleanup_errors:
            print("\nCleanup warnings:")
            for error in cleanup_errors:
                print(f"  - {error}")

    passed = sum(1 for r in results if r.status == "PASS")
    failed = [r for r in results if r.status == "FAIL"]
    skipped = [r for r in results if r.status == "SKIP"]
    total_time = sum(r.duration for r in results)
    print("")
    print(
        f"===== Summary: {passed} passed, {len(failed)} failed, "
        f"{len(skipped)} skipped, {len(results)} total ({total_time:.1f}s) ====="
    )
    for result in results:
        suffix = ""
        if result.status == "SKIP":
            suffix = f" - {short(result.message, 160)}"
        elif result.status == "FAIL":
            first = result.message.splitlines()[0] if result.message else ""
            suffix = f" - {short(first, 160)}"
        print(f"  {result.status:4} {result.case.id} {result.case.name}{suffix}")

    if env is not None and env.log_path:
        if failed:
            print(f"\nPingWAF log (kept for diagnosis): {env.log_path}")
            print("Last log lines:")
            print(env.log_tail(30))
        elif (
            env.self_start
            and env.work_dir
            and not args.work_dir
            and not args.keep_work_dir
        ):
            shutil.rmtree(env.work_dir, ignore_errors=True)

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
