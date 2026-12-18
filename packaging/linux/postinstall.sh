#!/bin/sh
# PingWAF post-install hook (deb postinst / rpm %post).
# POSIX sh; must never fail on systems without systemd (containers, chroots).
set -eu

SERVICE_USER="pingwaf"
SERVICE_GROUP="pingwaf"
STATE_DIR="/var/lib/pingwaf"
CONFIG_DIR="/etc/pingwaf"

# Create the system account once, preferring the distro tools and falling
# back to plain useradd/groupadd for minimal images.
if ! getent group "$SERVICE_GROUP" >/dev/null 2>&1; then
    if command -v groupadd >/dev/null 2>&1; then
        groupadd --system "$SERVICE_GROUP" >/dev/null 2>&1 || true
    elif command -v addgroup >/dev/null 2>&1; then
        addgroup -S "$SERVICE_GROUP" >/dev/null 2>&1 || true
    fi
fi

if ! getent passwd "$SERVICE_USER" >/dev/null 2>&1; then
    if command -v useradd >/dev/null 2>&1; then
        useradd --system --gid "$SERVICE_GROUP" --home-dir "$STATE_DIR" \
            --shell /usr/sbin/nologin --comment "PingWAF service account" \
            "$SERVICE_USER" >/dev/null 2>&1 || true
    elif command -v adduser >/dev/null 2>&1; then
        adduser -S -D -H -h "$STATE_DIR" -s /sbin/nologin \
            -G "$SERVICE_GROUP" "$SERVICE_USER" >/dev/null 2>&1 || true
    fi
fi

# Runtime state and configuration directories.
mkdir -p "$STATE_DIR" "$CONFIG_DIR" "$STATE_DIR/cache"
if getent passwd "$SERVICE_USER" >/dev/null 2>&1; then
    chown -R "$SERVICE_USER:$SERVICE_GROUP" "$STATE_DIR" >/dev/null 2>&1 || true
    chown root:"$SERVICE_GROUP" "$CONFIG_DIR" >/dev/null 2>&1 || true
    chmod 0750 "$CONFIG_DIR" >/dev/null 2>&1 || true
    # /etc/pingwaf/pingwaf.env may hold instance secrets: keep it private.
    if [ -f "$CONFIG_DIR/pingwaf.env" ]; then
        chown root:"$SERVICE_GROUP" "$CONFIG_DIR/pingwaf.env" >/dev/null 2>&1 || true
        chmod 0640 "$CONFIG_DIR/pingwaf.env" >/dev/null 2>&1 || true
    fi
fi

# Refresh systemd unit cache when systemd is actually present. The package
# deliberately does NOT enable or start the service: the database URL and
# admin password still have to be configured first.
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null 2>&1 || true
fi

exit 0
