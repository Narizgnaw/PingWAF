#!/bin/sh
# PingWAF post-remove hook (deb postrm / rpm %postun).
# Refreshes systemd's unit cache when systemd is present; never fails without it.
set -eu

if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || true
fi

exit 0
