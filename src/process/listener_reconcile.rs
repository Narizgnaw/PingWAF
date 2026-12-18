// Copyright 2024-2025 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Zero-downtime listener set reconciliation.
//!
//! Pingora creates its listening sockets once, when `ProxyServer::new` builds
//! its `Service`s; a configuration update can hot-reload locations, upstreams
//! and certificates, but it cannot add or remove a listening address in the
//! running process. Port-level sites therefore apply a changed listener set
//! by replacing the process through pingora's upgrade path:
//!
//! 1. the old process spawns a replacement with the *same* command line and
//!    environment (so `--db-url` / `--admin-addr` / `PINGWAF_*` survive) plus
//!    [`UPGRADE_ENV`] and [`INHERITED_ENV`];
//! 2. the replacement preflights every desired address that is **not** in the
//!    inherited set before it reports readiness (a taken or forbidden port
//!    makes it exit non-zero, and the old process keeps serving);
//! 3. once the replacement reports ready, the old process signals itself
//!    `SIGQUIT`; pingora sends all listening fds over the upgrade socket and
//!    drains;
//! 4. the replacement receives the fds, keeps the ones for addresses that are
//!    still desired (pruning the rest via pingora's `expected_listen_addrs`),
//!    binds the newly added addresses, and starts serving.
//!
//! Only the listener-shaping fields of `PingapConfig.servers` participate in
//! the fingerprint; a changed `locations` list, upstream, certificate or
//! plugin never triggers a process replacement.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use pingap_config::ServerConf as PingapServerConf;
use serde::{Deserialize, Serialize};
use tracing::{error, info, warn};

use super::{
    RestartProcessCommand, restart_with_env, set_restart_process_command,
};

const LOG_TARGET: &str = "pingwaf::listener_reconcile";

/// File inside the agent cache directory listing extra listeners to add on
/// top of the built-in HTTP/HTTPS listeners. This is the control-plane hook
/// for this branch; the follow-up data-plane branch will feed the same
/// listener set from the `RuleBundle`. Format:
///
/// ```json
/// [{"addr": "127.0.0.1:18182", "protocol": "http"}]
/// ```
pub const EXTRA_LISTENERS_FILE: &str = "extra_listeners.json";

/// State file the data plane writes after each reconcile attempt, read by the
/// control plane (or an operator) to report `synced` / `applying` / `failed`.
pub const STATUS_FILE: &str = "listener_reconcile_status.json";
/// Failure detail written by a replacement that fails preflight, so the old
/// process can include the concrete reason (e.g. `Address already in use`) in
/// the error it reports to the control plane.
pub const FAILURE_FILE: &str = "listener_reconcile_last_error.txt";
/// Desired listener addresses written by the old process right before it
/// starts a replacement, so the replacement's preflight knows exactly which
/// new ports to test-bind (no hardcoded port list or test hook needed).
pub const DESIRED_FILE: &str = "listener_desired.json";

/// Set on the replacement process: take over the old listeners (`-u`).
pub const UPGRADE_ENV: &str = "PINGWAF_RECONCILE_UPGRADE";
/// Set on the replacement process: comma-separated addresses the old process
/// is handing over over the upgrade socket. These must not be preflight-bound
/// by the replacement (they are still bound by the old process).
pub const INHERITED_ENV: &str = "PINGWAF_RECONCILE_INHERITED";
/// Overrides the pingora upgrade socket path. Old and replacement must agree.
pub const UPGRADE_SOCK_ENV: &str = "PINGWAF_UPGRADE_SOCK";
/// How long the old process waits for the replacement to report ready.
pub const READY_TIMEOUT_ENV: &str = "PINGWAF_RESTART_READY_TIMEOUT_SECS";
/// Grace period (seconds) before the pingora runtimes are stopped after
/// `SIGQUIT`. Kept short for the data plane so the old process leaves quickly.
pub const GRACE_PERIOD_ENV: &str = "PINGWAF_DATA_GRACE_PERIOD_SECS";
/// Maximum time (seconds) pingora waits for its runtimes to finish draining.
pub const SHUTDOWN_TIMEOUT_ENV: &str = "PINGWAF_DATA_SHUTDOWN_TIMEOUT_SECS";

const DEFAULT_READY_TIMEOUT_SECS: u64 = 30;
const DEFAULT_GRACE_PERIOD_SECS: u64 = 1;
const DEFAULT_SHUTDOWN_TIMEOUT_SECS: u64 = 5;

/// An extra listener requested through [`EXTRA_LISTENERS_FILE`].
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ExtraListener {
    /// `host:port` — e.g. `127.0.0.1:18182`, `[::]:8080`.
    pub addr: String,
    /// `http` (default) or `https`.
    #[serde(default = "default_protocol")]
    pub protocol: String,
}

fn default_protocol() -> String {
    "http".to_string()
}

/// A single listener as recorded in the status file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListenerEntry {
    pub name: String,
    pub addr: String,
    pub tls: bool,
}

#[derive(Debug, Serialize)]
struct ReconcileStatus<'a> {
    state: &'a str,
    generation: Option<&'a str>,
    previous_generation: Option<&'a str>,
    error: Option<&'a str>,
    listeners: Vec<ListenerEntry>,
    pid: u32,
    updated_at: u64,
}

#[derive(Clone, Debug)]
struct RunningSnapshot {
    fingerprint: String,
    listeners: Vec<ListenerEntry>,
}

static RUNNING: OnceLock<RwLock<Option<RunningSnapshot>>> = OnceLock::new();
static INIT: AtomicBool = AtomicBool::new(false);

fn running_lock() -> &'static RwLock<Option<RunningSnapshot>> {
    RUNNING.get_or_init(|| RwLock::new(None))
}

/// Resolves the pingora upgrade socket for this deployment.
///
/// Old and replacement must agree on the path. An explicit
/// [`UPGRADE_SOCK_ENV`] wins; otherwise the path is derived from the process
/// command line and the listener/admin environment, which are identical
/// across generations but different for every test instance.
pub fn upgrade_sock_path() -> String {
    if let Ok(value) = std::env::var(UPGRADE_SOCK_ENV) {
        let value = value.trim();
        if !value.is_empty() {
            return value.to_string();
        }
    }
    let mut hasher = DefaultHasher::new();
    for arg in std::env::args().skip(1) {
        arg.hash(&mut hasher);
    }
    for key in [
        "PINGWAF_MODE",
        "PINGWAF_ADMIN_ADDR",
        "PINGWAF_GRPC_ADDR",
        "PINGWAF_LISTEN_HTTP_ADDR",
        "PINGWAF_LISTEN_HTTPS_ADDR",
        "PINGWAF_CACHE_DIR",
    ] {
        key.hash(&mut hasher);
        std::env::var(key).unwrap_or_default().hash(&mut hasher);
    }
    format!("/tmp/pingwaf_upgrade_{:016x}.sock", hasher.finish())
}

/// Path of the pid file shared with the replacement. PingWAF does not
/// daemonize, so this is only used by `wait_for_ready` when the replacement
/// forks a daemon; keeping it deterministic still avoids clashes between
/// instances.
pub fn pid_file_path() -> String {
    format!("{}.pid", upgrade_sock_path())
}

pub fn ready_sock_path() -> PathBuf {
    PathBuf::from(format!("{}.ready", upgrade_sock_path()))
}

pub fn ready_timeout() -> Duration {
    let secs = std::env::var(READY_TIMEOUT_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(DEFAULT_READY_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

pub fn grace_period_secs() -> u64 {
    std::env::var(GRACE_PERIOD_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_GRACE_PERIOD_SECS)
}

pub fn shutdown_timeout_secs() -> u64 {
    std::env::var(SHUTDOWN_TIMEOUT_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_SHUTDOWN_TIMEOUT_SECS)
}

/// Whether this process was launched as the replacement of a listener
/// reconcile. The data plane sets pingora's `Opt.upgrade` from this.
pub fn is_reconcile_upgrade() -> bool {
    std::env::var(UPGRADE_ENV).ok().as_deref() == Some("1")
}

/// Registers the restart command for PingWAF modes. Called once from `run`;
/// the replacement receives the exact same arguments and environment, so
/// `all-in-one --db-url ...` does not lose its options on the second run.
pub fn init_process() {
    if INIT.swap(true, Ordering::SeqCst) {
        return;
    }
    let Ok(exec_path) = std::env::current_exe() else {
        warn!(target: LOG_TARGET, "cannot resolve current executable; listener reconcile disabled");
        return;
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log_level = std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string());
    set_restart_process_command(RestartProcessCommand {
        exec_path,
        log_level,
        args,
        ready_sock: ready_sock_path(),
        ready_timeout: ready_timeout(),
        pid_file: pid_file_path(),
        extra_env: Vec::new(),
    });
}

/// Reads the extra-listener hook file. A missing file is an empty list; a
/// malformed file is an error so a bad control-plane write cannot silently
/// drop a listener.
pub fn load_extra_listeners(cache_dir: &Path) -> anyhow::Result<Vec<ExtraListener>> {
    let path = cache_dir.join(EXTRA_LISTENERS_FILE);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!("cannot read extra listeners {}", path.display())
            });
        }
    };
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let listeners: Vec<ExtraListener> = serde_json::from_str(&raw)
        .with_context(|| format!("invalid extra listeners in {}", path.display()))?;
    for listener in &listeners {
        let protocol = listener.protocol.trim().to_ascii_lowercase();
        if protocol != "http" && protocol != "https" {
            anyhow::bail!(
                "unsupported protocol '{}' for listener {} (expected http or https)",
                listener.protocol,
                listener.addr
            );
        }
        if listener.addr.trim().is_empty() {
            anyhow::bail!("extra listener has an empty addr");
        }
    }
    Ok(listeners)
}

/// Fingerprint of the raw hook file, used by the hot-reload watcher to
/// notice a control-plane update without re-reading a large config.
pub fn extra_listeners_fingerprint(cache_dir: &Path) -> String {
    let path = cache_dir.join(EXTRA_LISTENERS_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let mut hasher = DefaultHasher::new();
            bytes.hash(&mut hasher);
            format!("{:016x}", hasher.finish())
        }
        Err(_) => String::new(),
    }
}

/// Canonical, listener-only representation of a server. `locations` and other
/// request-routing fields are deliberately excluded so location edits never
/// trigger a process replacement.
fn listener_descriptor(name: &str, conf: &PingapServerConf) -> String {
    // `{:?}` keeps durations/byte sizes deterministic; the field list covers
    // everything that shapes the socket, protocol or listener-level transport.
    format!(
        "name={name};addr={};tls={:?};client_ca={};h2={:?};h1={:?};pq={:?};\
         tls_min={:?};tls_max={:?};ciphers={:?};suites={:?};\
         keepalive_idle={:?};keepalive_interval={:?};keepalive_count={:?};\
         user_timeout={:?};fastopen={:?};reuseport={:?};ipv6only={:?};\
         h2_streams={:?};h2_header_list={:?};h2_window={:?};h2_conn_window={:?};\
         h2_idle={:?};conn_timeout={:?};read_timeout={:?};write_timeout={:?};\
         keepalive_limit={:?};pipelining={:?};recvbuf={:?};sndbuf={:?}",
        conf.addr,
        conf.global_certificates,
        conf.client_ca_pem.as_deref().map(hash_str).unwrap_or_default(),
        conf.enabled_h2,
        conf.http1_enabled,
        conf.pq_mode,
        conf.tls_min_version,
        conf.tls_max_version,
        conf.tls_cipher_list,
        conf.tls_ciphersuites,
        conf.tcp_idle,
        conf.tcp_interval,
        conf.tcp_probe_count,
        conf.tcp_user_timeout,
        conf.tcp_fastopen,
        conf.reuse_port,
        conf.ipv6_only,
        conf.h2_max_concurrent_streams,
        conf.h2_max_header_list_size,
        conf.h2_initial_window_size,
        conf.h2_initial_connection_window_size,
        conf.h2_idle_timeout,
        conf.downstream_connection_timeout,
        conf.downstream_read_timeout,
        conf.downstream_write_timeout,
        conf.keepalive_request_limit,
        conf.h1_pipelining,
        conf.tcp_recv_buf,
        conf.tcp_snd_buf,
    )
}

fn hash_str(value: &str) -> String {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Stable fingerprint of the listener set (address, protocol/TLS and socket
/// options). Two configurations with the same fingerprint need no process
/// replacement, even if locations, upstreams, certificates or plugins differ.
pub fn listener_fingerprint(
    servers: &HashMap<String, PingapServerConf>,
) -> (String, Vec<ListenerEntry>) {
    let mut names: Vec<&String> = servers.keys().collect();
    names.sort();
    let mut descriptors = BTreeMap::new();
    let mut entries = Vec::new();
    for name in names {
        let conf = &servers[name];
        descriptors.insert(name.clone(), listener_descriptor(name, conf));
        entries.push(ListenerEntry {
            name: name.clone(),
            addr: conf.addr.clone(),
            tls: conf.global_certificates.unwrap_or(false),
        });
    }
    let canonical = descriptors
        .iter()
        .map(|(name, desc)| format!("{name}={desc}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut hasher = DefaultHasher::new();
    canonical.hash(&mut hasher);
    (format!("{:016x}", hasher.finish()), entries)
}

/// Listener addresses of a server map, comma-separated entries flattened,
/// sorted and deduplicated. Used for the inheritance list handed to the
/// replacement.
#[allow(dead_code)]
pub fn listener_addrs(
    servers: &HashMap<String, PingapServerConf>,
) -> Vec<String> {
    let mut addrs: Vec<String> = servers
        .values()
        .flat_map(|conf| {
            conf.addr
                .split(',')
                .map(str::trim)
                .filter(|addr| !addr.is_empty())
                .map(str::to_string)
        })
        .collect();
    addrs.sort();
    addrs.dedup();
    addrs
}

/// Records the listener set the running process actually serves. Called once
/// when the data plane finishes binding its listeners; also writes the
/// `synced` status file.
pub fn set_running_servers(
    servers: &HashMap<String, PingapServerConf>,
    cache_dir: &Path,
) {
    let (fingerprint, listeners) = listener_fingerprint(servers);
    *running_lock().write().unwrap_or_else(|e| e.into_inner()) =
        Some(RunningSnapshot {
            fingerprint: fingerprint.clone(),
            listeners: listeners.clone(),
        });
    write_status(
        cache_dir,
        "synced",
        Some(&fingerprint),
        None,
        None,
        listeners,
    );
}

pub fn running_fingerprint() -> Option<String> {
    running_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|snapshot| snapshot.fingerprint.clone())
}

pub fn running_listeners() -> Vec<ListenerEntry> {
    running_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|snapshot| snapshot.listeners.clone())
        .unwrap_or_default()
}

pub fn running_addrs() -> Vec<String> {
    let mut addrs: Vec<String> = running_listeners()
        .iter()
        .flat_map(|entry| {
            entry
                .addr
                .split(',')
                .map(str::trim)
                .filter(|addr| !addr.is_empty())
                .map(str::to_string)
        })
        .collect();
    addrs.sort();
    addrs.dedup();
    addrs
}

/// Writes the status file read by the control plane.
pub fn write_status(
    cache_dir: &Path,
    state: &str,
    generation: Option<&str>,
    previous_generation: Option<&str>,
    error: Option<&str>,
    listeners: Vec<ListenerEntry>,
) {
    let status = ReconcileStatus {
        state,
        generation,
        previous_generation,
        error,
        listeners,
        pid: std::process::id(),
        updated_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default(),
    };
    let path = cache_dir.join(STATUS_FILE);
    match serde_json::to_string_pretty(&status) {
        Ok(json) => {
            if let Err(err) = std::fs::write(&path, json) {
                warn!(target: LOG_TARGET, path = %path.display(), error = %err,
                    "cannot write listener reconcile status");
            }
        }
        Err(err) => warn!(target: LOG_TARGET, error = %err,
            "cannot serialize listener reconcile status"),
    }
}

/// Result of comparing a desired listener set with the running one.
#[derive(Debug, PartialEq, Eq)]
pub enum ReconcileOutcome {
    /// Listener set is unchanged: continue with normal hot reload.
    Unchanged,
    /// A zero-downtime replacement was started and reported ready; the
    /// current process has been signalled to hand over its fds and exit.
    Started { generation: String },
}

/// Baseline listener addresses of the PingWAF data plane (the two built-in
/// listeners, honouring the same environment overrides as configuration
/// generation). Used for the preflight check.
fn base_listener_addrs() -> Vec<String> {
    vec![
        crate::pingwaf::public_listen_addr(
            "PINGWAF_LISTEN_HTTP_ADDR",
            "PINGWAF_ANALYSIS_HTTP_ADDR",
            80,
        ),
        crate::pingwaf::public_listen_addr(
            "PINGWAF_LISTEN_HTTPS_ADDR",
            "PINGWAF_ANALYSIS_HTTPS_ADDR",
            443,
        ),
    ]
}

fn preflight_bind(addr: &str) -> anyhow::Result<()> {
    let listener = std::net::TcpListener::bind(addr)
        .with_context(|| format!("cannot bind desired listener {addr}"))?;
    drop(listener);
    Ok(())
}

fn write_failure(cache_dir: &str, message: &str) {
    let path = Path::new(cache_dir).join(FAILURE_FILE);
    if let Err(err) = std::fs::write(&path, message) {
        warn!(target: LOG_TARGET, path = %path.display(), error = %err,
            "cannot write listener reconcile failure detail");
    }
}

fn take_failure(cache_dir: &Path) -> Option<String> {
    let path = cache_dir.join(FAILURE_FILE);
    let detail = std::fs::read_to_string(&path).ok();
    let _ = std::fs::remove_file(&path);
    detail
        .map(|detail| detail.trim().to_string())
        .filter(|detail| !detail.is_empty())
}

/// Runs before the replacement starts its control plane and data plane: if
/// this process is an upgrade replacement, every desired listener that is
/// not inherited from the old process must be bindable right now. Failing
/// here exits the replacement before it reports ready, so the old process is
/// never signalled and keeps serving.
pub fn preflight_upgrade(cache_dir: &str) -> anyhow::Result<()> {
    if !is_reconcile_upgrade() {
        return Ok(());
    }
    let inherited_raw =
        std::env::var(INHERITED_ENV).unwrap_or_default();
    let inherited: HashSet<String> = inherited_raw
        .split(',')
        .map(str::trim)
        .filter(|addr| !addr.is_empty())
        .map(str::to_string)
        .collect();
    // The old process writes the exact desired listener address list right
    // before spawning the replacement. Fall back to the legacy base listeners
    // only when that file is absent (older parent process).
    let desired = match std::fs::read_to_string(
        Path::new(cache_dir).join(DESIRED_FILE),
    ) {
        Ok(raw) if !raw.trim().is_empty() => {
            match serde_json::from_str::<Vec<String>>(&raw) {
                Ok(addrs) => addrs,
                Err(err) => {
                    let message = format!(
                        "replacement cannot parse desired listeners: {err:#}"
                    );
                    write_failure(cache_dir, &message);
                    return Err(anyhow::anyhow!(message));
                }
            }
        }
        _ => base_listener_addrs(),
    };
    let mut checked = Vec::new();
    for addr in desired {
        if inherited.contains(&addr) {
            continue;
        }
        if let Err(err) = preflight_bind(&addr) {
            let message = format!(
                "replacement cannot bind new listener {addr}; old process keeps serving: {err:#}"
            );
            write_failure(cache_dir, &message);
            return Err(anyhow::anyhow!(message));
        }
        checked.push(addr);
    }
    info!(target: LOG_TARGET,
        %inherited_raw,
        checked = %checked.join(","),
        "listener reconcile preflight passed"
    );
    Ok(())
}

/// Compares `desired` with the running listener set and, when they differ,
/// starts a zero-downtime replacement.
///
/// This is the internal capability the control plane calls (directly, or via
/// the watcher driven by [`EXTRA_LISTENERS_FILE`]). It never returns `Ok`
/// for a started replacement whose readiness failed: the error string is
/// also written to the status file and returned for reporting back.
pub async fn reconcile_listeners(
    desired: &HashMap<String, PingapServerConf>,
    cache_dir: &Path,
) -> Result<ReconcileOutcome, String> {
    let (desired_fp, desired_entries) = listener_fingerprint(desired);
    let Some(current_fp) = running_fingerprint() else {
        // Data plane not fully started yet; treat the first build as the
        // running set rather than replacing the process.
        set_running_servers(desired, cache_dir);
        return Ok(ReconcileOutcome::Unchanged);
    };
    if desired_fp == current_fp {
        return Ok(ReconcileOutcome::Unchanged);
    }
    let current_entries = running_listeners();
    let current_addrs = running_addrs();
    info!(target: LOG_TARGET,
        current = %current_fp,
        desired = %desired_fp,
        current_addrs = %current_addrs.join(","),
        desired_addrs = %desired_entries.iter().map(|e| e.addr.as_str()).collect::<Vec<_>>().join(","),
        "listener set changed, starting zero-downtime replacement"
    );
    write_status(
        cache_dir,
        "applying",
        Some(&desired_fp),
        Some(&current_fp),
        None,
        current_entries.clone(),
    );

    // Keep the built-in two addresses in the inherited list only when they
    // were actually running; the old process sends everything it bound.
    let extra_env = vec![
        (UPGRADE_ENV.to_string(), "1".to_string()),
        (UPGRADE_SOCK_ENV.to_string(), upgrade_sock_path()),
        (INHERITED_ENV.to_string(), current_addrs.join(",")),
    ];
    // Record the exact desired addresses for the replacement's preflight.
    if let Err(err) = std::fs::write(
        cache_dir.join(DESIRED_FILE),
        serde_json::to_string(&listener_addrs(desired))
            .unwrap_or_else(|_| "[]".to_string()),
    ) {
        warn!(target: LOG_TARGET, error = %err,
            "cannot write desired listener addresses for the replacement");
    }
    // A stale detail from an earlier attempt must not be attributed to this one.
    let _ = std::fs::remove_file(cache_dir.join(FAILURE_FILE));
    match restart_with_env(extra_env).await {
        Ok(()) => {
            info!(target: LOG_TARGET,
                generation = %desired_fp,
                "replacement is ready; current process handing over listeners"
            );
            Ok(ReconcileOutcome::Started {
                generation: desired_fp,
            })
        }
        Err(err) => {
            let detail = take_failure(cache_dir);
            let message = match detail {
                Some(detail) => {
                    format!("listener replacement failed: {err} ({detail})")
                }
                None => format!("listener replacement failed: {err}"),
            };
            error!(target: LOG_TARGET, error = %message,
                "replacement did not become ready; old listeners unchanged"
            );
            write_status(
                cache_dir,
                "failed",
                Some(&desired_fp),
                Some(&current_fp),
                Some(&message),
                current_entries,
            );
            Err(message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(addr: &str, locations: Option<Vec<String>>) -> PingapServerConf {
        PingapServerConf {
            addr: addr.to_string(),
            locations,
            global_certificates: Some(false),
            ..Default::default()
        }
    }

    #[test]
    fn fingerprint_ignores_locations_and_detects_address_changes() {
        let mut a = HashMap::new();
        a.insert("pingwaf".to_string(), server("127.0.0.1:18080", Some(vec!["l1".into()])));
        let mut b = HashMap::new();
        b.insert("pingwaf".to_string(), server("127.0.0.1:18080", Some(vec!["l1".into(), "l2".into()])));
        assert_eq!(
            listener_fingerprint(&a).0,
            listener_fingerprint(&b).0,
            "location changes must not count as listener changes"
        );

        let mut c = HashMap::new();
        c.insert("pingwaf".to_string(), server("127.0.0.1:18180", Some(vec!["l1".into()])));
        assert_ne!(listener_fingerprint(&a).0, listener_fingerprint(&c).0);

        let mut d = a.clone();
        d.insert("extra".to_string(), server("127.0.0.1:18182", Some(vec!["l1".into()])));
        assert_ne!(listener_fingerprint(&a).0, listener_fingerprint(&d).0);
        assert_eq!(
            listener_addrs(&d),
            vec!["127.0.0.1:18080".to_string(), "127.0.0.1:18182".to_string()]
        );
    }

    #[test]
    fn fingerprint_detects_protocol_and_socket_option_changes() {
        let mut a = HashMap::new();
        a.insert("pingwaf_tls".to_string(), PingapServerConf {
            addr: "127.0.0.1:18443".to_string(),
            global_certificates: Some(true),
            ..Default::default()
        });
        let mut b = a.clone();
        b.get_mut("pingwaf_tls").unwrap().global_certificates = Some(false);
        assert_ne!(listener_fingerprint(&a).0, listener_fingerprint(&b).0);

        let mut c = a.clone();
        c.get_mut("pingwaf_tls").unwrap().reuse_port = Some(true);
        assert_ne!(listener_fingerprint(&a).0, listener_fingerprint(&c).0);
    }
}
