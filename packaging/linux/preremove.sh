#!/bin/sh
# PingWAF pre-remove hook (deb prerm / rpm %preun).
# Stops a running service before its binary and unit are removed.
set -eu

SERVICE_NAME="pingwaf"
RUNNING=0

if command -v systemctl >/dev/null 2>&1; then
    if systemctl is-active --quiet "$SERVICE_NAME" >/dev/null 2>&1; then
        RUNNING=1
        systemctl stop "$SERVICE_NAME" >/dev/null 2>&1 || true
    fi
elif command -v service >/dev/null 2>&1; then
    if service "$SERVICE_NAME" status >/dev/null 2>&1; then
        service "$SERVICE_NAME" stop >/dev/null 2>&1 || true
    fi
fi

exit 0
