# PingWAF macOS package

`scripts/package-macos.sh` builds two artifacts for macOS (run it on a macOS
host; `pkgbuild` is only available through Xcode command line tools):

| Artifact | Contents |
|---|---|
| `PingWAF-<ver>-macos-<arch>.pkg` | pkgbuild product: `/usr/local/bin/pingwaf`, `/usr/local/etc/pingwaf/pingwaf.toml`, `/usr/local/share/doc/pingwaf/README.md`, `/usr/local/share/doc/pingwaf/LICENSE` |
| `pingwaf-macos-<arch>.tar.gz` | portable archive: `pingwaf`, `pingwaf.toml`, `README.md`, `LICENSE` |

Each artifact has a `.sha256` file (`shasum -a 256` format).

## Install

```sh
sudo installer -pkg PingWAF-<ver>-macos-<arch>.pkg -target /
/usr/local/bin/pingwaf --version
```

The package does not install or start a LaunchDaemon. Edit
`/usr/local/etc/pingwaf/pingwaf.toml` (database URL, admin credentials) and
start it in the foreground or under your process supervisor:

```sh
/usr/local/bin/pingwaf all-in-one --config /usr/local/etc/pingwaf/pingwaf.toml
```

The CI package is unsigned; macOS Gatekeeper may require right-click → Open on
the `.pkg`, or an organization can re-sign it with a Developer ID and notarize.

## Uninstall

```sh
sudo rm -f /usr/local/bin/pingwaf
sudo rm -rf /usr/local/etc/pingwaf
sudo rm -rf /usr/local/share/doc/pingwaf
```

The portable tarball is removed by deleting the directory it was extracted
into.
