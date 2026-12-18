#!/usr/bin/env bash
# Build Linux .deb and .rpm packages for PingWAF with nfpm.
#
# Usage:
#   scripts/package-linux.sh --binary <path-to-pingwaf> --version <ver> \
#                            --arch <amd64|arm64> --out <dir>
#
# Outputs into <dir>:
#   pingwaf_<ver>_linux_<arch>.deb   + .sha256
#   pingwaf-<ver>-linux-<arch>.rpm   + .sha256
#
# Environment:
#   NFPM             path to an existing nfpm binary (skips the download)
#   NFPM_VERSION     nfpm release to download when NFPM is unset (2.43.0)
#   NFPM_CACHE_DIR   where the downloaded binary is cached
#                    (default: ${TMPDIR:-/tmp}/pingwaf-nfpm)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
NFPM_VERSION="${NFPM_VERSION:-2.43.0}"
NFPM_CACHE_DIR="${NFPM_CACHE_DIR:-${TMPDIR:-/tmp}/pingwaf-nfpm}"

BINARY=""
VERSION=""
ARCH=""
OUT_DIR=""

usage() {
    sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "package-linux.sh: $*" >&2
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

[ -n "$BINARY" ] || die "--binary is required"
[ -n "$VERSION" ] || die "--version is required"
[ -n "$ARCH" ] || die "--arch is required"
[ -n "$OUT_DIR" ] || die "--out is required"

case "$ARCH" in
    amd64|arm64) ;;
    *) die "unsupported --arch '$ARCH' (expected amd64 or arm64)" ;;
esac

[ -f "$BINARY" ] || die "binary not found: $BINARY"
[ -r "$BINARY" ] || die "binary not readable: $BINARY"

# nfpm requires a numeric version; strip a leading v and reject anything that
# is not digit/dot/pre-release characters.
VERSION="${VERSION#v}"
case "$VERSION" in
    ""|*[!0-9A-Za-z.+-]*) die "invalid --version '$VERSION' (must be numeric x.y.z)" ;;
esac

# Resolve every input before changing directory.
BINARY_ABS="$(cd "$(dirname "$BINARY")" && pwd)/$(basename "$BINARY")"
mkdir -p "$OUT_DIR"
OUT_ABS="$(cd "$OUT_DIR" && pwd)"

# nfpm expects the host architecture name for its download asset.
host_arch() {
    case "$(uname -m)" in
        x86_64|amd64) echo "x86_64" ;;
        aarch64|arm64) echo "arm64" ;;
        *) die "unsupported host architecture: $(uname -m)" ;;
    esac
}

is_nfpm() {
    [ -x "$1" ] && "$1" --version >/dev/null 2>&1
}

resolve_nfpm() {
    if [ -n "${NFPM:-}" ]; then
        is_nfpm "$NFPM" || die "NFPM=$NFPM is not an executable nfpm binary"
        echo "$NFPM"
        return
    fi
    if command -v nfpm >/dev/null 2>&1; then
        command -v nfpm
        return
    fi
    local cached="$NFPM_CACHE_DIR/nfpm-$NFPM_VERSION"
    if is_nfpm "$cached"; then
        echo "$cached"
        return
    fi
    local asset="nfpm_${NFPM_VERSION}_Linux_$(host_arch).tar.gz"
    local url="https://github.com/goreleaser/nfpm/releases/download/v${NFPM_VERSION}/${asset}"
    local tmpdir
    tmpdir="$(mktemp -d "${TMPDIR:-/tmp}/nfpm-download.XXXXXX")"
    echo "nfpm not found; downloading $url" >&2
    mkdir -p "$NFPM_CACHE_DIR"
    curl -fsSL --retry 3 --retry-delay 2 -o "$tmpdir/$asset" "$url" \
        || die "failed to download $url"
    # The release tarball ships the nfpm binary at its root (plus docs); locate
    # and extract just the executable so layout changes cannot break us.
    tar -tzf "$tmpdir/$asset" | grep -Eq '(^|/)nfpm$' \
        || die "nfpm binary not found inside $asset"
    tar -xzf "$tmpdir/$asset" -C "$tmpdir" --wildcards '*/nfpm' 'nfpm' 2>/dev/null \
        || tar -xzf "$tmpdir/$asset" -C "$tmpdir"
    local extracted
    extracted="$(find "$tmpdir" -type f -name nfpm | head -n 1)"
    [ -n "$extracted" ] || die "failed to extract nfpm from $asset"
    chmod 0755 "$extracted"
    mv -f "$extracted" "$cached"
    rm -rf "$tmpdir"
    is_nfpm "$cached" || die "downloaded nfpm is not runnable: $cached"
    echo "$cached"
}

NFPM_BIN="$(resolve_nfpm)"
echo "==> nfpm: $NFPM_BIN ($("$NFPM_BIN" --version 2>/dev/null | head -n 1 || true))"
echo "==> pingwaf: $BINARY_ABS (version=$VERSION arch=$ARCH)"

# nfpm does not expand ${...} placeholders itself, so render the template with
# absolute paths into a temporary file (the build stays cwd-independent and
# the repo keeps a readable template).
export VERSION ARCH
export BINARY="$BINARY_ABS"
export PINGWAF_TOML="$REPO_ROOT/pingwaf.toml"
export ENV_EXAMPLE="$REPO_ROOT/packaging/linux/pingwaf.env.example"
export UNIT="$REPO_ROOT/packaging/linux/pingwaf.service"
export README="$REPO_ROOT/README.md"
export LICENSE="$REPO_ROOT/LICENSE"
export SCRIPTS_DIR="$REPO_ROOT/packaging/linux"

for required in "$PINGWAF_TOML" "$ENV_EXAMPLE" "$UNIT" "$README" "$LICENSE"; do
    [ -f "$required" ] || die "missing package input: $required"
done
for hook in postinstall.sh preremove.sh postremove.sh; do
    [ -f "$SCRIPTS_DIR/$hook" ] || die "missing maintainer script: $SCRIPTS_DIR/$hook"
done

CONFIG_TEMPLATE="$REPO_ROOT/packaging/nfpm.yaml"
[ -f "$CONFIG_TEMPLATE" ] || die "missing nfpm config: $CONFIG_TEMPLATE"

DEB_NAME="pingwaf_${VERSION}_linux_${ARCH}.deb"
RPM_NAME="pingwaf-${VERSION}-linux-${ARCH}.rpm"
DEB_PATH="$OUT_ABS/$DEB_NAME"
RPM_PATH="$OUT_ABS/$RPM_NAME"
TMP_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/nfpm-target.XXXXXX")"
trap 'rm -rf "$TMP_STAGE"' EXIT

CONFIG="$TMP_STAGE/nfpm.yaml"
{
    content="$(cat "$CONFIG_TEMPLATE")"
    for var in VERSION ARCH BINARY PINGWAF_TOML ENV_EXAMPLE UNIT README LICENSE SCRIPTS_DIR; do
        content="${content//\$\{$var\}/${!var}}"
    done
    printf '%s\n' "$content"
} > "$CONFIG"
# Fail loudly if a placeholder was added to the template but not rendered here.
if grep -Eq '\$\{[A-Z_][A-Z0-9_]*\}' "$CONFIG"; then
    die "unrendered placeholder left in $CONFIG: $(grep -Eo '\$\{[A-Z_][A-Z0-9_]*\}' "$CONFIG" | sort -u | tr '\n' ' ')"
fi

echo "==> building .deb"
"$NFPM_BIN" package --config "$CONFIG" --packager deb --target "$TMP_STAGE/$DEB_NAME"
mv -f "$TMP_STAGE/$DEB_NAME" "$DEB_PATH"

echo "==> building .rpm"
"$NFPM_BIN" package --config "$CONFIG" --packager rpm --target "$TMP_STAGE/$RPM_NAME"
mv -f "$TMP_STAGE/$RPM_NAME" "$RPM_PATH"

# sha256 files use the standard "sha256sum" output: "<hash>  <filename>"
# with no directory component, so `sha256sum -c` works from the output dir.
write_sha256() {
    local file="$1"
    local base
    base="$(basename "$file")"
    ( cd "$(dirname "$file")" && sha256sum "$base" > "$base.sha256" )
}

echo "==> writing checksums"
write_sha256 "$DEB_PATH"
write_sha256 "$RPM_PATH"

echo "==> packages written to $OUT_ABS"
for f in "$DEB_PATH" "$OUT_ABS/$DEB_NAME.sha256" "$RPM_PATH" "$OUT_ABS/$RPM_NAME.sha256"; do
    ls -l "$f"
done
echo "==> sha256sum -c:"
( cd "$OUT_ABS" && cat "$DEB_NAME.sha256" "$RPM_NAME.sha256" && sha256sum -c "$DEB_NAME.sha256" "$RPM_NAME.sha256" )
