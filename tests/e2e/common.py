"""Shared primitives for the PingWAF port-sites end-to-end suite.

Standard library only. This module deliberately avoids any third-party
dependency so the suite can run on a bare GitHub Actions runner or any host
with python3.
"""

from __future__ import annotations

import time
import traceback


class AssertionFailure(AssertionError):
    """A test expectation failed, with a message meant for the report."""


class SkipTest(Exception):
    """The test cannot run in this environment (missing optional precondition)."""


def require(condition, message: str) -> None:
    if not condition:
        raise AssertionFailure(message)


def require_eq(actual, expected, message: str) -> None:
    if actual != expected:
        raise AssertionFailure(f"{message} (expected {expected!r}, got {actual!r})")


def short(text, limit: int = 500) -> str:
    if text is None:
        return "<empty>"
    text = str(text)
    if len(text) <= limit:
        return text
    return text[:limit] + f"... (+{len(text) - limit} chars)"


def wait_until(predicate, timeout: float = 10.0, interval: float = 0.25, description: str = "condition"):
    """Poll ``predicate`` until it returns a truthy value.

    Any exception raised by the predicate is treated as "not yet" and included
    in the timeout message; this is what lets polling survive the 1–3 s window
    where the all-in-one process is doing a zero-downtime listener replacement.
    """
    deadline = time.monotonic() + timeout
    last_error = None
    last_value = None
    while time.monotonic() < deadline:
        try:
            value = predicate()
            if value:
                return value
            last_value = value
        except Exception as exc:  # noqa: BLE001 - polling intentionally retries
            last_error = exc
        time.sleep(interval)
    detail = f"timed out after {timeout:.1f}s waiting for {description}"
    if last_error is not None:
        detail += f"; last error: {type(last_error).__name__}: {last_error}"
    elif last_value is not None:
        detail += f"; last value: {short(last_value, 200)}"
    raise AssertionFailure(detail)


class TestCase:
    def __init__(self, case_id: str, name: str, func, group: str = ""):
        self.id = case_id
        self.name = name
        self.func = func
        self.group = group

    def matches(self, filters) -> bool:
        if not filters:
            return True
        case_id = self.id.lower()
        name = self.name.lower()
        group = self.group.lower()
        for raw in filters:
            f = raw.lower()
            # Short filters (B, T, V) select by id prefix; longer ones may
            # also match a word in the test name or group.
            if case_id.startswith(f) or f in case_id:
                return True
            if len(f) >= 3 and (f in name or f in group):
                return True
        return False

    def __repr__(self) -> str:
        return f"<TestCase {self.id} {self.name}>"


class Result:
    def __init__(self, case: TestCase, status: str, message: str = "", duration: float = 0.0):
        self.case = case
        self.status = status  # PASS | FAIL | SKIP
        self.message = message
        self.duration = duration


def format_exception(exc: BaseException) -> str:
    if isinstance(exc, (AssertionFailure, SkipTest)):
        return str(exc)
    return "unexpected error:\n" + "".join(
        traceback.format_exception(type(exc), exc, exc.__traceback__)
    ).rstrip()
