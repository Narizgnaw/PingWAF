#!/usr/bin/env bash
# Build macOS .pkg and portable .tar.gz packages for PingWAF.
#
# Usage:
#   scripts/package-macos.sh --binary <path-to-pingwaf> --version <ver> \
#                            --arch <amd64|arm64|universal> --out <dir>
#
# Outputs into <dir>:
#   PingWAF-<ver>-macos-<arch>.pkg     + .sha256
#   pingwaf-macos-<arch>.tar.gz        + .sha256
#
# Requires macOS (`pkgbuild` from the Xcode command line tools); any other
# host fails with a clear message instead of producing a fake artifact.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
HOST_OS="$(uname -s)"

BINARY=""
VERSION=""
ARCH=""
OUT_DIR=""

usage() {
    sed -n '2,16p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "package-macos.sh: $*" >&2
    exit 1
}

while [ $# -gt 0 ]; do
    case "$1" in
        --binary)
            [ $# -ge 2 ] || die "--binary needs a value"
            BINARY="$2"; shift 2 ;;
        --binary=*)
            BINARY="${1#*=}"; shift ;;
        --version)
            [ $# -ge 2 ] || die "--version needs a value"
            VERSION="$2"; shift 2 ;;
        --version=*)
            VERSION="${1#*=}"; shift ;;
        --arch)
            [ $# -ge 2 ] || die "--arch needs a value"
            ARCH="$2"; shift 2 ;;
        --arch=*)
            ARCH="${1#*=}"; shift ;;
        --out)
            [ $# -ge 2 ] || die "--out needs a value"
            OUT_DIR="$2"; shift 2 ;;
        --out=*)
            OUT_DIR="${1#*=}"; shift ;;
        -h|--help)
            usage; exit 0 ;;
        *)
            die "unknown argument: $1 (try --help)" ;;
    esac
done

# macOS-only: check before validating inputs so a wrong-host run reports the
# real reason (and never exits 0).
if [ "$HOST_OS" != "Darwin" ]; then
    echo "package-macos.sh: this script must run on macOS (Darwin); current host is $HOST_OS." >&2
    echo "The .pkg is produced on the macOS runners of the installers workflow." >&2
    exit 1
fi
command -v pkgbuild >/dev/null 2>&1 \
    || die "pkgbuild not found; install the Xcode command line tools (xcode-select --install)"

[ -n "$BINARY" ] || die "--binary is required"
[ -n "$VERSION" ] || die "--version is required"
[ -n "$ARCH" ] || die "--arch is required"
[ -n "$OUT_DIR" ] || die "--out is required"

case "$ARCH" in
    amd64|arm64|universal) ;;
    *) die "unsupported --arch '$ARCH' (expected amd64, arm64 or universal)" ;;
esac

VERSION="${VERSION#v}"
case "$VERSION" in
    ""|*[!0-9A-Za-z.+-]*) die "invalid --version '$VERSION' (must be numeric x.y.z)" ;;
esac

[ -f "$BINARY" ] || die "binary not found: $BINARY"
[ -r "$BINARY" ] || die "binary not readable: $BINARY"

BINARY_ABS="$(cd "$(dirname "$BINARY")" && pwd)/$(basename "$BINARY")"
mkdir -p "$OUT_DIR"
OUT_ABS="$(cd "$OUT_DIR" && pwd)"

for required in "$REPO_ROOT/pingwaf.toml" "$REPO_ROOT/README.md" "$REPO_ROOT/LICENSE"; do
    [ -f "$required" ] || die "missing package input: $required"
done
POSTINSTALL="$REPO_ROOT/packaging/macos/scripts/postinstall"
[ -f "$POSTINSTALL" ] || die "missing postinstall script: $POSTINSTALL"
[ -x "$POSTINSTALL" ] || chmod 0755 "$POSTINSTALL"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/pingwaf-macos.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

PKG_NAME="PingWAF-${VERSION}-macos-${ARCH}.pkg"
TAR_NAME="pingwaf-macos-${ARCH}.tar.gz"
PKG_PATH="$OUT_ABS/$PKG_NAME"
TAR_PATH="$OUT_ABS/$TAR_NAME"

# ── pkgbuild payload ────────────────────────────────────────────────────────
ROOT="$WORK_DIR/root"
mkdir -p "$ROOT/usr/local/bin" \
         "$ROOT/usr/local/etc/pingwaf" \
         "$ROOT/usr/local/share/doc/pingwaf"
install -m 0755 "$BINARY_ABS" "$ROOT/usr/local/bin/pingwaf"
install -m 0644 "$REPO_ROOT/pingwaf.toml" "$ROOT/usr/local/etc/pingwaf/pingwaf.toml"
install -m 0644 "$REPO_ROOT/README.md" "$ROOT/usr/local/share/doc/pingwaf/README.md"
install -m 0644 "$REPO_ROOT/LICENSE" "$ROOT/usr/local/share/doc/pingwaf/LICENSE"

SCRIPTS_STAGE="$WORK_DIR/scripts"
mkdir -p "$SCRIPTS_STAGE"
install -m 0755 "$POSTINSTALL" "$SCRIPTS_STAGE/postinstall"

echo "==> building $PKG_NAME"
pkgbuild \
    --root "$ROOT" \
    --scripts "$SCRIPTS_STAGE" \
    --identifier "io.pingwaf.pingwaf" \
    --version "$VERSION" \
    --install-location "/" \
    "$WORK_DIR/$PKG_NAME"
mv -f "$WORK_DIR/$PKG_NAME" "$PKG_PATH"

# ── portable tarball ────────────────────────────────────────────────────────
PORTABLE="$WORK_DIR/portable"
mkdir -p "$PORTABLE"
install -m 0755 "$BINARY_ABS" "$PORTABLE/pingwaf"
install -m 0644 "$REPO_ROOT/pingwaf.toml" "$PORTABLE/pingwaf.toml"
install -m 0644 "$REPO_ROOT/README.md" "$PORTABLE/README.md"
install -m 0644 "$REPO_ROOT/LICENSE" "$PORTABLE/LICENSE"

echo "==> building $TAR_NAME"
# COPYFILE_DISABLE keeps macOS bsdtar from adding ._ AppleDouble entries.
( cd "$PORTABLE" && COPYFILE_DISABLE=1 tar -czf "$WORK_DIR/$TAR_NAME" \
    pingwaf pingwaf.toml README.md LICENSE )
mv -f "$WORK_DIR/$TAR_NAME" "$TAR_PATH"

# ── checksums ───────────────────────────────────────────────────────────────
hash_cmd() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        die "neither sha256sum nor shasum is available"
    fi
}

write_sha256() {
    local file="$1"
    local base
    base="$(basename "$file")"
    printf '%s  %s\n' "$(hash_cmd "$file")" "$base" > "$file.sha256"
}

echo "==> writing checksums"
write_sha256 "$PKG_PATH"
write_sha256 "$TAR_PATH"

echo "==> packages written to $OUT_ABS"
for f in "$PKG_PATH" "$PKG_PATH.sha256" "$TAR_PATH" "$TAR_PATH.sha256"; do
    ls -l "$f"
done
echo "==> sha256:"
cat "$PKG_PATH.sha256" "$TAR_PATH.sha256"
