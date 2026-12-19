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

use crate::webhook::send_notification;
use pingap_core::{NotificationData, NotificationLevel};
use std::io;
use std::path::PathBuf;
use std::process;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use tracing::{error, info, warn};

#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static LOG_TARGET: &str = "main::process";

static START_TIME: LazyLock<Duration> =
    LazyLock::new(|| Duration::from_secs(pingap_core::now_sec()));

static ADMIN_ADDR: OnceLock<String> = OnceLock::new();

/// Sets the admin address for the application.
/// This address is used for administrative access and can only be set once.
///
/// # Arguments
/// * `addr` - The address string to use for admin access
pub fn set_admin_addr(addr: &str) {
    ADMIN_ADDR.get_or_init(|| addr.to_string());
}

/// Returns the currently configured admin address, if one is set.
///
/// Returns:
/// * `Option<String>` - The admin address if configured, None otherwise
pub fn get_admin_addr() -> Option<String> {
    ADMIN_ADDR.get().cloned()
}

/// Returns the process start time in seconds since startup.
///
/// Returns:
/// * `u64` - Number of seconds since the process started
pub fn get_start_time() -> u64 {
    START_TIME.as_secs()
}

#[derive(Debug, Default)]
pub struct RestartProcessCommand {
    pub exec_path: PathBuf,
    pub log_level: String,
    pub args: Vec<String>,
    /// Unix socket the replacement connects to once it is ready for the
    /// listening sockets; lives next to the upgrade socket.
    pub ready_sock: PathBuf,
    /// How long to wait for that before abandoning the restart.
    pub ready_timeout: Duration,
    /// The pid file both generations share. The replacement's daemon writes
    /// its pid there as soon as it has forked, which lets the wait notice a
    /// daemon that died before it could report.
    pub pid_file: String,
    /// Extra environment variables for the replacement process. The listener
    /// reconciler uses this to pass the inherited listener set and the
    /// upgrade flag without changing the command line (which must stay
    /// byte-for-byte identical so `--db-url` and friends survive a restart).
    pub extra_env: Vec<(String, String)>,
}

impl RestartProcessCommand {
    /// Spawns the replacement process **without waiting** for it to exit.
    ///
    /// The new process is started with `-d` (daemon) and `-u` (upgrade), so it
    /// daemonizes itself and takes over the listening sockets from the current
    /// process. We must NOT use `Command::output()` here: it blocks until the
    /// child exits and reads its stdout/stderr to EOF, which never happens for a
    /// long-running daemon, and it would keep this task blocked while the old
    /// process is being torn down. Return the child handle instead.
    ///
    /// stdout/stderr are **inherited**, not discarded. Pingora only redirects a
    /// daemon's stderr when `basic.error_log` is configured; otherwise it keeps
    /// whatever it was given (`Stdio::keep()`). Handing the child `/dev/null`
    /// here therefore threw away every diagnostic the new process produced
    /// before its own logger was up - which is exactly the window where a
    /// failed hot upgrade dies.
    fn exec(
        &self,
        extra_env: &[(String, String)],
    ) -> io::Result<process::Child> {
        Command::new(&self.exec_path)
            .env("RUST_LOG", &self.log_level)
            .env(READY_SOCK_ENV, &self.ready_sock)
            .envs(self.extra_env.iter().map(|(k, v)| (k, v)))
            .envs(extra_env.iter().map(|(k, v)| (k, v)))
            .args(&self.args)
            // Keep the replacement in the same working directory: PingWAF's
            // default cache dir (`./data/cache`), relative `--config` paths
            // and log paths are all relative to it.
            .current_dir(std::env::current_dir()?)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
    }
}

static CMD: OnceLock<RestartProcessCommand> = OnceLock::new();

/// Sets the command configuration used for process restarts.
/// This configuration is stored statically and can only be set once.
///
/// # Arguments
/// * `data` - The restart command configuration to store
pub fn set_restart_process_command(data: RestartProcessCommand) {
    CMD.get_or_init(|| data);
}

static PROCESS_RESTAR_COUNT: LazyLock<AtomicU32> =
    LazyLock::new(|| AtomicU32::new(0));
static PROCESS_RESTARTING: LazyLock<AtomicBool> =
    LazyLock::new(|| AtomicBool::new(false));

/// Environment variable through which a restarting pingap tells its
/// replacement where to report readiness: set on the spawned process by
/// [`restart_now`], read by [`new_ready_notify_service`] in the new one.
pub const READY_SOCK_ENV: &str = "PINGAP_READY_SOCK";

/// Default for `basic.restart_ready_timeout`.
pub const DEFAULT_RESTART_READY_TIMEOUT: Duration = Duration::from_secs(60);

/// How often the wait looks at the spawned process and the pid file.
#[cfg(unix)]
const READY_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// A replacement can connect to the readiness socket without ever writing its
/// pid. Bound that read locally so a broken replacement cannot hold the
/// restart waiter open until the outer deadline.
const READY_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// A replacement must not sit forever reporting readiness to an old process
/// that has stopped reading the Unix socket.
const READY_NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);

/// Initiates an immediate process restart.
///
/// This function will:
/// 1. Check if a restart is already in progress
/// 2. Send a notification about the restart
/// 3. Bind the readiness socket, then spawn the replacement process (with
///    `-d -u`, so it daemonizes and takes over the listeners) with the
///    socket's path in its environment
/// 4. Wait for the replacement to connect to that socket, which it does right
///    before its bootstrap asks this process for the listening sockets; abort
///    the restart if it exits, its daemon dies, or `restart_ready_timeout`
///    passes first (see [`wait_for_ready`])
/// 5. Send a SIGQUIT signal to the current process so it hands off the listening
///    sockets and exits gracefully
///
/// **Ordering matters.** Pingora's zero-downtime upgrade makes the *new* process
/// the fd receiver (it binds and listens on the upgrade socket, then `accept`s)
/// and the *old* process the fd sender (it `connect`s to that socket on SIGQUIT).
/// Both sides only retry the handshake for ~5s. If we signalled the old process
/// first and spawned the new one afterwards (the previous behaviour), the old
/// process could exhaust its retries and shut down before the new one finished
/// booting and bound the socket — leaving the old process exited and the new one
/// failing its bootstrap. So we start the new process first, then signal.
///
/// Note: pingora's fd transfer is **Linux only**. On other platforms
/// (e.g. macOS) the new `-u` process cannot acquire the listeners and exits;
/// use `--autoreload` (hot reload) for local development instead.
///
/// # Errors
/// Returns an error if:
/// - A restart is already in progress
/// - The restart command is not configured
/// - The restart command fails to spawn
#[cfg(unix)]
pub async fn restart_now() -> io::Result<()> {
    restart_inner(Vec::new()).await
}

/// Same as [`restart_now`], but passes additional environment variables to
/// the replacement. Used by the listener reconciler to tell the replacement
/// which listening addresses it inherits over the upgrade socket and that it
/// must take over the sockets instead of binding them fresh.
#[cfg(unix)]
pub async fn restart_with_env(
    extra_env: Vec<(String, String)>,
) -> io::Result<()> {
    restart_inner(extra_env).await
}

#[cfg(unix)]
async fn restart_inner(extra_env: Vec<(String, String)>) -> io::Result<()> {
    let restarting = PROCESS_RESTARTING.swap(true, Ordering::Relaxed);
    if restarting {
        error!(target: LOG_TARGET, "pingap is restarting now");
        return Err(std::io::Error::new(
            io::ErrorKind::InvalidInput,
            "Pingap is restarting",
        ));
    }
    let Some(cmd) = CMD.get() else {
        PROCESS_RESTARTING.store(false, Ordering::Relaxed);
        return Err(std::io::Error::new(
            io::ErrorKind::NotFound,
            "Command not found",
        ));
    };
    info!(target: LOG_TARGET, "pingap will restart");
    send_notification(NotificationData {
        category: "restart".to_string(),
        message: format!("Restart now, pid:{}", std::process::id()),
        ..Default::default()
    })
    .await;

    // Bind the readiness socket before spawning, so the replacement can never
    // report to nobody ...
    let listener = match ReadyListener::bind(&cmd.ready_sock) {
        Ok(listener) => listener,
        Err(e) => {
            PROCESS_RESTARTING.store(false, Ordering::Relaxed);
            error!(
                target: LOG_TARGET,
                path = %cmd.ready_sock.display(), error = %e,
                "unable to bind the readiness socket, not restarting"
            );
            return Err(e);
        },
    };
    // ... then start it, so it can bind the upgrade socket and wait to receive
    // the listening fds ...
    let child = match cmd.exec(&extra_env) {
        Ok(child) => child,
        Err(e) => {
            PROCESS_RESTARTING.store(false, Ordering::Relaxed);
            return Err(e);
        },
    };
    let new_pid = child.id();
    info!(
        target: LOG_TARGET,
        new_pid,
        "new pingap process spawned, sending sockets to it"
    );

    // A successful spawn only means `execve` worked. The signal below is a
    // point of no return: pingora stops accepting once its close timeout
    // elapses and exits when the grace period does, so signalling ourselves
    // next to a replacement that already died takes the whole service down -
    // several minutes later, which makes it look unrelated to the restart.
    if let Err(e) = wait_for_ready(
        listener,
        child,
        new_pid,
        cmd.ready_timeout,
        &cmd.pid_file,
    )
    .await
    {
        PROCESS_RESTARTING.store(false, Ordering::Relaxed);
        error!(
            target: LOG_TARGET,
            new_pid, error = %e,
            "new pingap process is not ready, keeping the current one"
        );
        return Err(e);
    }

    // ... then signal the current process to transfer its sockets and exit.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(std::process::id() as i32),
        nix::sys::signal::SIGQUIT,
    )?;
    // After pingora has had time to send the listening fds, stop this old
    // process's control-plane listeners from accepting: both generations share
    // the admin/gRPC ports through SO_REUSEPORT during the handover, and an
    // old process that keeps accepting would reset those requests when it
    // exits. 600ms is well past the fd send (which happens immediately on
    // SIGQUIT) and well before the replacement starts reporting heartbeats.
    if let Some(hook) = CONTROL_PLANE_DRAIN_HOOK.get() {
        let hook = *hook;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            hook();
        });
    }
    Ok(())
}

/// Registered by the all-in-one entry point: asks the control plane to stop
/// accepting connections on this process after a listener handover. Absent in
/// agent-only builds, which run no control plane.
static CONTROL_PLANE_DRAIN_HOOK: OnceLock<fn()> = OnceLock::new();

/// Installs the post-handover control-plane drain hook (all-in-one only).
pub fn set_control_plane_drain_hook(hook: fn()) {
    let _ = CONTROL_PLANE_DRAIN_HOOK.set(hook);
}

/// True while this process has already spawned its replacement and is
/// draining: listener reconciles must not start another restart.
pub fn is_restarting() -> bool {
    PROCESS_RESTARTING.load(Ordering::Relaxed)
}

/// The listening end of the readiness channel. Bound before the replacement
/// is spawned; the socket file is removed again on drop, whichever way the
/// restart ends.
#[cfg(unix)]
struct ReadyListener {
    path: PathBuf,
    listener: tokio::net::UnixListener,
}

#[cfg(unix)]
impl ReadyListener {
    fn bind(path: &Path) -> io::Result<Self> {
        // A leftover from a restart that never completed would fail the bind.
        if let Err(e) = std::fs::remove_file(path)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        let listener = tokio::net::UnixListener::bind(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            listener,
        })
    }

    /// Waits for the replacement to connect and identify itself by pid.
    async fn accept(&self) -> io::Result<u32> {
        let (mut stream, _) = self.listener.accept().await?;
        let mut buf = [0u8; 32];
        let n = tokio::time::timeout(READY_READ_TIMEOUT, stream.read(&mut buf))
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "replacement connected to the readiness socket but sent no pid",
                )
            })??;
        Ok(std::str::from_utf8(&buf[..n])
            .ok()
            .and_then(|pid| pid.trim().parse().ok())
            .unwrap_or_default())
    }
}

#[cfg(unix)]
impl Drop for ReadyListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Waits until the replacement reports that it is ready for the listening
/// sockets, or until it is clear that it never will.
///
/// Three things end the wait. Success: the replacement connects to the
/// readiness socket. Failure: the spawned process exits non-zero, or the
/// daemon it forked - found through the shared pid file - is gone before it
/// reported, or `ready_timeout` passes. Waiting here cannot deadlock the
/// hand-over: the replacement reports *before* its bootstrap asks this process
/// for the sockets, and those only leave on SIGQUIT.
#[cfg(unix)]
async fn wait_for_ready(
    listener: ReadyListener,
    mut child: process::Child,
    new_pid: u32,
    ready_timeout: Duration,
    pid_file: &str,
) -> io::Result<()> {
    let deadline = tokio::time::Instant::now() + ready_timeout;
    let mut poll = tokio::time::interval(READY_POLL_INTERVAL);
    let mut spawned_exited = false;
    // One accept future for the whole wait. `select!` drops the losing
    // branch every round, and a fresh `accept()` per iteration could be
    // dropped by a poll tick between accepting the connection and reading
    // the pid from it, silently losing the report and timing out.
    let accept = listener.accept();
    tokio::pin!(accept);
    loop {
        tokio::select! {
            accepted = &mut accept => {
                let daemon_pid = accepted?;
                info!(
                    target: LOG_TARGET,
                    new_pid, daemon_pid,
                    "new pingap process is ready for the sockets"
                );
                return Ok(());
            },
            _ = poll.tick() => {
                if !spawned_exited {
                    match child.try_wait() {
                        Ok(Some(status)) if !status.success() => {
                            return Err(io::Error::other(format!(
                                "new process({new_pid}) exited with {status} before it was ready"
                            )));
                        },
                        // With `-d` the spawned process leaves as soon as it
                        // has forked the daemon; the pid file tracks it from
                        // here on.
                        Ok(Some(_)) => spawned_exited = true,
                        Ok(None) => {},
                        Err(e) => warn!(
                            target: LOG_TARGET,
                            new_pid, error = %e,
                            "unable to check the new pingap process"
                        ),
                    }
                } else if let Some(pid) = daemon_pid_from(pid_file)
                    && !process_is_running(pid)
                {
                    return Err(io::Error::other(format!(
                        "new daemon({pid}) exited before it was ready"
                    )));
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "new process({new_pid}) did not report readiness within {ready_timeout:?}"
                        ),
                    ));
                }
            },
        }
    }
}

/// The pid the replacement's daemon wrote to the shared pid file, if any and
/// if it is not this process's own (pingora renames the old file away before
/// forking, but be safe).
#[cfg(unix)]
fn daemon_pid_from(pid_file: &str) -> Option<i32> {
    let pid: i32 = std::fs::read_to_string(pid_file)
        .ok()?
        .trim()
        .parse()
        .ok()?;
    (pid != std::process::id() as i32).then_some(pid)
}

#[cfg(unix)]
fn process_is_running(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

/// Reports readiness to the pingap that spawned this one. Runs as a service
/// the bootstrap service depends on, so the report goes out right before this
/// process asks the old one for the listening sockets - which the old one
/// only sends once it has that report.
pub struct ReadyNotifyService {
    path: PathBuf,
}

/// The service to run before bootstrap when this process was started by a
/// restart, `None` for a normal start. The variable is left in place: a
/// restart from this process sets a fresh value on the process it spawns.
pub fn new_ready_notify_service() -> Option<ReadyNotifyService> {
    let path = std::env::var_os(READY_SOCK_ENV)?;
    Some(ReadyNotifyService {
        path: PathBuf::from(path),
    })
}

#[async_trait::async_trait]
impl pingora::services::background::BackgroundService for ReadyNotifyService {
    async fn start_with_ready_notifier(
        &self,
        _shutdown: pingora::server::ShutdownWatch,
        ready_notifier: pingora::services::ServiceReadyNotifier,
    ) {
        match notify_ready(&self.path).await {
            Ok(()) => info!(
                target: LOG_TARGET,
                path = %self.path.display(),
                "reported readiness to the previous pingap process"
            ),
            // Not fatal here: the old process decides what silence means
            // (it abandons the restart and keeps serving), and bootstrap
            // must still run for the failure to surface on this side.
            Err(e) => warn!(
                target: LOG_TARGET,
                path = %self.path.display(), error = %e,
                "unable to report readiness to the previous pingap process"
            ),
        }
        ready_notifier.notify_ready();
    }
}

#[cfg(unix)]
async fn notify_ready(path: &Path) -> io::Result<()> {
    let report = async {
        let mut stream = tokio::net::UnixStream::connect(path).await?;
        stream
            .write_all(std::process::id().to_string().as_bytes())
            .await?;
        stream.shutdown().await
    };
    tokio::time::timeout(READY_NOTIFY_TIMEOUT, report)
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out reporting readiness to the previous process",
            )
        })??;
    Ok(())
}

#[cfg(not(unix))]
async fn notify_ready(_path: &PathBuf) -> io::Result<()> {
    Err(io::Error::other("readiness reporting needs unix sockets"))
}

/// Initiates an immediate process restart on Windows.
///
/// Windows has no `SIGQUIT` listener hand-over, so the restart is
/// restart-based:
/// - inside the Windows service host (`PINGWAF_SERVICE_CHILD=1`) the child
///   exits with code 86 and the host starts a fresh `all-in-one` process;
/// - in user mode a detached `__restart-helper` waits for this PID to exit
///   and then relaunches the binary with the original arguments, logging to
///   `<data>\logs\pingwaf-restart.log`.
///
/// `extra_env` is ignored: the Unix upgrade socket variables it carries have
/// no meaning on Windows, where the replacement binds every listener fresh.
#[cfg(windows)]
pub async fn restart_now() -> io::Result<()> {
    restart_windows().await
}

/// Windows counterpart of the Unix hand-over restart. See [`restart_now`].
#[cfg(windows)]
pub async fn restart_with_env(
    _extra_env: Vec<(String, String)>,
) -> io::Result<()> {
    restart_windows().await
}

#[cfg(windows)]
async fn restart_windows() -> io::Result<()> {
    if PROCESS_RESTARTING.swap(true, Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Pingap is restarting",
        ));
    }
    if std::env::var("PINGWAF_SERVICE_CHILD").ok().as_deref() == Some("1") {
        info!(
            target: LOG_TARGET,
            "Windows service child requests a restart (exit code 86); the service host will relaunch it"
        );
        std::process::exit(86);
    }
    let exe = std::env::current_exe()?;
    let original: Vec<std::ffi::OsString> =
        std::env::args_os().skip(1).collect();
    let log = restart_log_path();
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let helper_pid: u32;
    #[cfg(not(feature = "edge"))]
    {
        let mut helper_args: Vec<std::ffi::OsString> = vec![
            std::ffi::OsString::from("__restart-helper"),
            std::ffi::OsString::from("--wait-pid"),
            std::ffi::OsString::from(std::process::id().to_string()),
            std::ffi::OsString::from("--log"),
            log.as_os_str().to_os_string(),
            std::ffi::OsString::from("--"),
        ];
        helper_args.extend(original);
        // Spawn without inheriting the caller's stdout pipe: the helper and
        // the replacement process outlive the parent, and an inherited pipe
        // would block any caller capturing output.
        let helper = crate::win::util::spawn_detached(
            &exe,
            &helper_args,
            &[],
            None,
            None,
        )
        .map_err(io::Error::other)?;
        helper_pid = helper.id();
    }
    #[cfg(feature = "edge")]
    {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("__restart-helper")
            .arg("--wait-pid")
            .arg(std::process::id().to_string())
            .arg("--log")
            .arg(&log)
            .arg("--")
            .args(&original)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0800_0000);
        let helper = cmd.spawn()?;
        helper_pid = helper.id();
    }
    info!(
        target: LOG_TARGET,
        helper_pid,
        log = %log.display(),
        "restart helper started; exiting current process"
    );
    // Flush tracing and let the helper take over.
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::process::exit(0);
}

#[cfg(windows)]
fn restart_log_path() -> std::path::PathBuf {
    let data_dir = std::env::var_os("PINGWAF_DATA_DIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("ProgramData")
                .filter(|value| !value.is_empty())
                .map(|dir| std::path::PathBuf::from(dir).join("PingWAF"))
        })
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    data_dir.join("logs").join("pingwaf-restart.log")
}

/// Schedules a process restart after a 60-second delay.
///
/// This function will:
/// 1. Increment the restart counter
/// 2. Wait 60 seconds
/// 3. Verify no other restart was requested during the wait
/// 4. Execute the restart if this is still the most recent restart request
///
/// If the restart fails, an error notification will be sent.
pub async fn restart() {
    let count = PROCESS_RESTAR_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    tokio::time::sleep(Duration::from_secs(60)).await;
    if count == PROCESS_RESTAR_COUNT.load(Ordering::Relaxed)
        && let Err(e) = restart_now().await
    {
        error!(
            target: LOG_TARGET,
            error = %e,
            "restart fail"
        );
        send_notification(NotificationData {
            level: NotificationLevel::Error,
            category: "restart_fail".to_string(),
            message: e.to_string(),
            ..Default::default()
        })
        .await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Short on purpose: AF_UNIX paths are capped at about 100 bytes and a
    /// TMPDIR can eat most of that.
    fn sock_path(tag: &str) -> PathBuf {
        PathBuf::from(format!(
            "/tmp/pingap-ready-{}-{tag}.sock",
            std::process::id()
        ))
    }

    #[tokio::test]
    async fn test_ready_channel_round_trip() {
        let path = sock_path("ok");
        let listener = ReadyListener::bind(&path).unwrap();
        // Stands in for the spawned process: alive for the whole wait.
        let child = Command::new("sleep").arg("5").spawn().unwrap();
        let new_pid = child.id();
        // Report and wait side by side, the way the two processes do.
        let (waited, reported) = tokio::join!(
            wait_for_ready(
                listener,
                child,
                new_pid,
                Duration::from_secs(5),
                "/nonexistent/pingap-test.pid",
            ),
            notify_ready(&path),
        );
        reported.expect("the report must go through");
        waited.expect("the report must end the wait");
        // The socket file does not outlive the wait.
        assert_eq!(false, path.exists());
    }

    #[tokio::test]
    async fn test_ready_wait_notices_an_early_exit() {
        let path = sock_path("exit");
        let listener = ReadyListener::bind(&path).unwrap();
        let child = Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap();
        let new_pid = child.id();
        let err = wait_for_ready(
            listener,
            child,
            new_pid,
            Duration::from_secs(5),
            "/nonexistent/pingap-test.pid",
        )
        .await
        .expect_err("must fail");
        assert_eq!(
            true,
            err.to_string()
                .contains("exited with exit status: 3 before it was ready"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn test_ready_wait_times_out() {
        let path = sock_path("timeout");
        let listener = ReadyListener::bind(&path).unwrap();
        let child = Command::new("sleep").arg("5").spawn().unwrap();
        let new_pid = child.id();
        let err = wait_for_ready(
            listener,
            child,
            new_pid,
            Duration::from_millis(500),
            "/nonexistent/pingap-test.pid",
        )
        .await
        .expect_err("must time out");
        assert_eq!(io::ErrorKind::TimedOut, err.kind());
        assert_eq!(false, path.exists());
    }

    #[test]
    fn test_new_ready_notify_service_needs_the_env() {
        // The variable is never set in the test process.
        assert_eq!(true, new_ready_notify_service().is_none());
    }
}
