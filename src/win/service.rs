//! Windows service lifecycle, user-mode process management, firewall rules and
//! the service host supervisor.
//!
//! The host (`pingwaf.exe service host`) is a thin SCM shell around the
//! `all-in-one` process: it keeps the child's stdout/stderr in
//! `<data>\logs\pingwaf-service.log`, restarts it on every exit (with crash
//! backoff) and stops it on `STOP`/`SHUTDOWN`.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::win::paths::{
    Layout, SERVICE_DESCRIPTION, SERVICE_DISPLAY_NAME, SERVICE_NAME, exe_path,
};
use crate::win::util::{
    ProcessImage, kill_pid, probe_process_image, process_alive, quote_arg_str,
    rotate_log, run_hidden, to_wide,
};

/// Exit code a child uses to ask the host for an immediate restart.
pub const RESTART_EXIT_CODE: i32 = 86;

// ───────────────────────── service manager ─────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceState {
    Stopped,
    StartPending,
    StopPending,
    Running,
    Paused,
    Other(u32),
}

impl ServiceState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Stopped => "已停止",
            Self::StartPending => "正在启动",
            Self::StopPending => "正在停止",
            Self::Running => "运行中",
            Self::Paused => "已暂停",
            Self::Other(_) => "未知状态",
        }
    }
}

impl From<u32> for ServiceState {
    fn from(code: u32) -> Self {
        match code {
            1 => Self::Stopped,
            2 => Self::StartPending,
            3 => Self::StopPending,
            4 => Self::Running,
            7 => Self::Paused,
            other => Self::Other(other),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServiceStatusInfo {
    pub installed: bool,
    pub state: ServiceState,
    pub pid: u32,
}

struct ScHandle(*mut core::ffi::c_void);

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by OpenSCManagerW/OpenServiceW and
        // is closed exactly once here.
        unsafe {
            windows_sys::Win32::System::Services::CloseServiceHandle(self.0);
        }
    }
}

fn last_error_code() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn last_error_text() -> String {
    std::io::Error::last_os_error().to_string()
}

/// Opens the local service manager with the least access a call needs.
/// Read-only queries only need `SC_MANAGER_CONNECT`, which ordinary
/// interactive users are granted by default (so a non-admin tray can show
/// whether the installed service is running).
fn open_scm(access: u32) -> Result<ScHandle, String> {
    // SAFETY: NULL machine/database names target the local service manager.
    let handle = unsafe {
        windows_sys::Win32::System::Services::OpenSCManagerW(
            std::ptr::null(),
            std::ptr::null(),
            access,
        )
    };
    if handle.is_null() {
        let err = last_error_code();
        return Err(if err == 5 {
            "需要管理员权限：请以管理员身份运行终端后再试".to_string()
        } else {
            format!("无法打开服务管理器: {}", last_error_text())
        });
    }
    Ok(ScHandle(handle))
}

const SCM_CONNECT: u32 =
    windows_sys::Win32::System::Services::SC_MANAGER_CONNECT;

/// Queries a service. `Ok(None)` means "not installed"; `Err` means the
/// service could not be inspected (e.g. access denied) and must not be
/// mistaken for "not installed".
pub fn service_status(name: &str) -> Result<Option<ServiceStatusInfo>, String> {
    use windows_sys::Win32::System::Services::{
        OpenServiceW, QueryServiceStatusEx, SC_STATUS_PROCESS_INFO,
        SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
    };
    let scm = open_scm(SCM_CONNECT)?;
    let wide = to_wide(name);
    // SAFETY: `scm` is a valid handle and `wide` is NUL-terminated.
    let service =
        unsafe { OpenServiceW(scm.0, wide.as_ptr(), SERVICE_QUERY_STATUS) };
    if service.is_null() {
        let err = last_error_code();
        if err == 1060 {
            return Ok(None);
        }
        return Err(format!("无法打开服务 {name}: {}", last_error_text()));
    }
    let service = ScHandle(service);
    let mut info: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
    let mut needed = 0u32;
    let size = std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32;
    // SAFETY: `info` is a properly sized SERVICE_STATUS_PROCESS buffer.
    let ok = unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&mut info as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            size,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(format!("查询服务状态失败: {}", last_error_text()));
    }
    Ok(Some(ServiceStatusInfo {
        installed: true,
        state: ServiceState::from(info.dwCurrentState),
        pid: info.dwProcessId,
    }))
}

/// Installs or updates the service. Returns a human-readable outcome.
pub fn service_install(
    name: &str,
    config: &Path,
    display_name: Option<&str>,
    description: Option<&str>,
    demand: bool,
    recovery: bool,
) -> Result<String, String> {
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfig2W, ChangeServiceConfigW, CreateServiceW,
        OpenServiceW, SC_ACTION, SC_ACTION_RESTART, SERVICE_ALL_ACCESS,
        SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DESCRIPTION,
        SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_DEMAND_START,
        SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
        SERVICE_QUERY_STATUS, SERVICE_START, SERVICE_STOP,
        SERVICE_WIN32_OWN_PROCESS,
    };

    let exe = exe_path();
    // The service binary path is parsed by the SCM with CommandLineToArgvW
    // rules, so every argument (notably a `--name` containing spaces or
    // quotes) must be quoted the same way.
    let bin_path = format!(
        "\"{}\" service host --name {} --config {}",
        exe.display().to_string().replace('/', "\\"),
        quote_arg_str(name),
        quote_arg_str(&config.display().to_string())
    );
    let display = display_name.unwrap_or(SERVICE_DISPLAY_NAME);
    let description = description.unwrap_or(SERVICE_DESCRIPTION);
    let start_type = if demand {
        SERVICE_DEMAND_START
    } else {
        SERVICE_AUTO_START
    };

    let scm = open_scm(
        windows_sys::Win32::System::Services::SC_MANAGER_CREATE_SERVICE
            | SCM_CONNECT,
    )?;
    let wide_name = to_wide(name);
    let wide_display = to_wide(display);
    let wide_bin = to_wide(&bin_path);

    // SAFETY: all pointers reference NUL-terminated UTF-16 buffers that
    // outlive the calls; LocalSystem has no password (NULL).
    let created = unsafe {
        CreateServiceW(
            scm.0,
            wide_name.as_ptr(),
            wide_display.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            start_type,
            SERVICE_ERROR_NORMAL,
            wide_bin.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };

    let (service, outcome) = if created.is_null() {
        let err = last_error_code();
        if err != 1073 {
            return Err(format!(
                "创建服务 {name} 失败（错误 {err}）: {}",
                last_error_text()
            ));
        }
        // SAFETY: existing service; open it with the rights needed below.
        let existing = unsafe {
            OpenServiceW(
                scm.0,
                wide_name.as_ptr(),
                SERVICE_CHANGE_CONFIG
                    | SERVICE_QUERY_STATUS
                    | SERVICE_START
                    | SERVICE_STOP,
            )
        };
        if existing.is_null() {
            return Err(format!(
                "服务 {name} 已存在但无法更新: {}",
                last_error_text()
            ));
        }
        // SAFETY: handles and strings are valid for the call duration.
        let changed = unsafe {
            ChangeServiceConfigW(
                existing,
                SERVICE_WIN32_OWN_PROCESS,
                start_type,
                SERVICE_ERROR_NORMAL,
                wide_bin.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                wide_display.as_ptr(),
            )
        };
        if changed == 0 {
            let err = last_error_text();
            // SAFETY: close the handle we opened.
            unsafe {
                windows_sys::Win32::System::Services::CloseServiceHandle(
                    existing,
                );
            }
            return Err(format!("更新服务 {name} 配置失败: {err}"));
        }
        (ScHandle(existing), "已存在，已更新启动配置")
    } else {
        (ScHandle(created), "已安装")
    };

    // Description (best effort: an old Server 2008 without this call still
    // keeps a working service).
    let mut wide_desc = to_wide(description);
    let desc_struct = SERVICE_DESCRIPTIONW {
        lpDescription: wide_desc.as_mut_ptr(),
    };
    // SAFETY: SERVICE_CONFIG_DESCRIPTION expects a SERVICE_DESCRIPTIONW.
    let _ = unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_DESCRIPTION,
            (&desc_struct as *const SERVICE_DESCRIPTIONW).cast(),
        )
    };

    if recovery {
        let mut actions = [
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 5_000,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 10_000,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 30_000,
            },
        ];
        let failure = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 86_400,
            lpRebootMsg: std::ptr::null_mut(),
            lpCommand: std::ptr::null_mut(),
            cActions: actions.len() as u32,
            lpsaActions: actions.as_mut_ptr(),
        };
        // SAFETY: buffer and array outlive the call.
        let ok = unsafe {
            ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                (&failure as *const SERVICE_FAILURE_ACTIONSW).cast(),
            )
        };
        if ok == 0 {
            return Err(format!(
                "服务已安装，但设置失败恢复策略失败: {}",
                last_error_text()
            ));
        }
    }

    Ok(format!(
        "Windows 服务 {name} {outcome}（启动方式：{}）",
        if demand { "手动" } else { "自动" }
    ))
}

/// Stops and removes the service (if present). Returns `Ok(true)` when a
/// service was removed, `Ok(false)` when none was installed.
pub fn service_uninstall(
    name: &str,
    remove_firewall: bool,
) -> Result<bool, String> {
    use windows_sys::Win32::System::Services::{
        DeleteService, OpenServiceW, SERVICE_QUERY_STATUS, SERVICE_STOP,
    };
    let mut removed = false;
    match service_status(name) {
        Ok(Some(info)) if info.installed => {
            if matches!(
                info.state,
                ServiceState::Running
                    | ServiceState::StartPending
                    | ServiceState::Paused
            ) {
                let _ = service_stop(name, Duration::from_secs(30));
            }
            let scm = open_scm(SCM_CONNECT)?;
            let wide = to_wide(name);
            // SAFETY: `scm` is a valid handle and `wide` is NUL-terminated.
            let service = unsafe {
                OpenServiceW(
                    scm.0,
                    wide.as_ptr(),
                    SERVICE_STOP | DELETE_RIGHT | SERVICE_QUERY_STATUS,
                )
            };
            if service.is_null() {
                let err = last_error_code();
                if err != 1060 {
                    return Err(format!(
                        "无法打开服务 {name} 以卸载: {}",
                        last_error_text()
                    ));
                }
            } else {
                let handle = ScHandle(service);
                // SAFETY: `handle` is an open service handle with DELETE.
                let ok = unsafe { DeleteService(handle.0) };
                if ok == 0 {
                    let err = last_error_code();
                    if err != 1072 {
                        return Err(format!(
                            "删除服务 {name} 失败（错误 {err}）: {}",
                            last_error_text()
                        ));
                    }
                }
                removed = true;
            }
        },
        Ok(_) => {},
        Err(err) => return Err(err),
    }
    if remove_firewall {
        let _ = firewall_remove_all();
    }
    Ok(removed)
}

const DELETE_RIGHT: u32 = 0x0001_0000;

pub fn service_start(name: &str, timeout: Duration) -> Result<(), String> {
    use windows_sys::Win32::System::Services::{
        OpenServiceW, SERVICE_QUERY_STATUS, SERVICE_START, StartServiceW,
    };
    let scm = open_scm(SCM_CONNECT)?;
    let wide = to_wide(name);
    // SAFETY: valid SCM handle and NUL-terminated name.
    let service = unsafe {
        OpenServiceW(scm.0, wide.as_ptr(), SERVICE_START | SERVICE_QUERY_STATUS)
    };
    if service.is_null() {
        return Err(format!("无法打开服务 {name}: {}", last_error_text()));
    }
    let handle = ScHandle(service);
    // SAFETY: StartServiceW with no arguments.
    let ok = unsafe { StartServiceW(handle.0, 0, std::ptr::null()) };
    if ok == 0 {
        let err = last_error_code();
        if err != 1056 {
            return Err(format!(
                "启动服务 {name} 失败（错误 {err}）: {}",
                last_error_text()
            ));
        }
    }
    wait_for_state(name, ServiceState::Running, timeout)
}

pub fn service_stop(name: &str, timeout: Duration) -> Result<(), String> {
    use windows_sys::Win32::System::Services::{
        ControlService, OpenServiceW, SERVICE_QUERY_STATUS, SERVICE_STATUS,
        SERVICE_STOP,
    };
    let status = service_status(name)?;
    let Some(info) = status else {
        return Ok(());
    };
    if matches!(
        info.state,
        ServiceState::Stopped | ServiceState::StopPending
    ) {
        if info.state == ServiceState::StopPending {
            wait_for_state(name, ServiceState::Stopped, timeout)?;
        }
        return Ok(());
    }
    let scm = open_scm(SCM_CONNECT)?;
    let wide = to_wide(name);
    // SAFETY: valid SCM handle and NUL-terminated name.
    let service = unsafe {
        OpenServiceW(scm.0, wide.as_ptr(), SERVICE_STOP | SERVICE_QUERY_STATUS)
    };
    if service.is_null() {
        return Err(format!("无法打开服务 {name}: {}", last_error_text()));
    }
    let handle = ScHandle(service);
    let mut raw: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: valid service handle and out-pointer.
    let ok = unsafe { ControlService(handle.0, 1, &mut raw) };
    if ok == 0 {
        let err = last_error_code();
        if err != 1062 && err != 1060 {
            return Err(format!(
                "停止服务 {name} 失败（错误 {err}）: {}",
                last_error_text()
            ));
        }
    }
    wait_for_state(name, ServiceState::Stopped, timeout)
}

pub fn service_restart(name: &str, timeout: Duration) -> Result<(), String> {
    service_stop(name, timeout)?;
    let deadline = Instant::now() + timeout;
    loop {
        if !process_alive(
            service_status(name)
                .ok()
                .flatten()
                .map(|info| info.pid)
                .unwrap_or(0),
        ) {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    service_start(name, timeout)
}

fn wait_for_state(
    name: &str,
    desired: ServiceState,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let status = service_status(name)?;
        let Some(info) = status else {
            return Err(format!("服务 {name} 不存在"));
        };
        if info.state == desired {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "等待服务 {name} 变为「{}」超时（当前：{}）",
                desired.label(),
                info.state.label()
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ───────────────────────── user mode ─────────────────────────

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UserModeInfo {
    pub pid: u32,
    pub config_path: String,
    pub admin_addr: String,
    pub started_at: u64,
}

pub fn read_user_mode(layout: &Layout) -> Option<UserModeInfo> {
    let text = std::fs::read_to_string(layout.user_mode_json()).ok()?;
    serde_json::from_str(&text).ok()
}

/// Identity of the process behind a recorded PID (Windows reuses PIDs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessIdentity {
    /// Live process running our PingWAF executable.
    Ours,
    /// Live process that is something else (stale or reused PID).
    Other,
    /// No live process with that PID.
    Gone,
    /// Process exists but cannot be inspected (running with higher
    /// privileges than us): neither safe to kill nor safe to call stale.
    Unreachable,
}

/// Normalizes a Windows image path for case-insensitive comparison.
///
/// Returns `None` when the value carries no directory component: such a path
/// is not comparable against a full image path and callers must fall back to
/// the file-name rule instead of guessing.
fn normalize_image_path(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    // `QueryFullProcessImageNameW` may return the extended-length form.
    let trimmed = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let unified = trimmed.replace('/', "\\");
    if !unified.contains('\\') {
        return None;
    }
    Some(unified.to_lowercase())
}

fn classify_probe(
    probe: ProcessImage,
    expected_name: &str,
    expected_path: Option<&Path>,
) -> ProcessIdentity {
    match probe {
        ProcessImage::Image(image) => {
            // The file name must always match; a PID reused by an unrelated
            // executable is never ours.
            let same_name = image
                .file_name()
                .map(|name| {
                    name.to_string_lossy().to_lowercase() == expected_name
                })
                .unwrap_or(false);
            if !same_name {
                return ProcessIdentity::Other;
            }
            // When both sides carry a directory, a same-named executable in
            // another directory is a different program: require the full
            // path to match case-insensitively.
            match (
                expected_path.and_then(normalize_image_path),
                normalize_image_path(&image),
            ) {
                (Some(expected), Some(found)) if expected != found => {
                    ProcessIdentity::Other
                },
                // Not comparable (no resolved path on either side): keep the
                // file-name rule.
                _ => ProcessIdentity::Ours,
            }
        },
        ProcessImage::Gone => ProcessIdentity::Gone,
        ProcessImage::AccessDenied => ProcessIdentity::Unreachable,
    }
}

fn classify_process(pid: u32) -> ProcessIdentity {
    let exe = exe_path();
    let expected_name = exe
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| "pingwaf.exe".to_string());
    classify_probe(probe_process_image(pid), &expected_name, Some(&exe))
}

/// Read-only, three-state view of the user-mode process recorded in
/// `run\user-mode.json`.
///
/// `Unreachable` must never be folded into `NotRunning`: the recorded process
/// exists but runs with higher privileges than the caller, so "not running"
/// would be a lie in `service status`, `doctor` and the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserModeState {
    /// No record, or the recorded PID is stale / belongs to another program.
    NotRunning,
    /// A live process that is verifiably our own executable.
    Running { pid: u32 },
    /// The recorded PID exists but cannot be inspected (access denied).
    Unreachable { pid: u32 },
}

impl UserModeState {
    /// PID of the recorded process, if any record points at a live process.
    pub fn pid(&self) -> Option<u32> {
        match self {
            UserModeState::NotRunning => None,
            UserModeState::Running { pid }
            | UserModeState::Unreachable { pid } => Some(*pid),
        }
    }

    /// Stable machine-readable tag used in `service status --json`.
    pub fn tag(&self) -> &'static str {
        match self {
            UserModeState::NotRunning => "not_running",
            UserModeState::Running { .. } => "running",
            UserModeState::Unreachable { .. } => "unreachable",
        }
    }
}

/// Three-state probe of the recorded user-mode process (see
/// [`UserModeState`]).
pub fn user_mode_state(layout: &Layout) -> UserModeState {
    let Some(info) = read_user_mode(layout) else {
        return UserModeState::NotRunning;
    };
    match classify_process(info.pid) {
        ProcessIdentity::Ours => UserModeState::Running { pid: info.pid },
        ProcessIdentity::Unreachable => {
            UserModeState::Unreachable { pid: info.pid }
        },
        ProcessIdentity::Other | ProcessIdentity::Gone => {
            UserModeState::NotRunning
        },
    }
}

pub fn user_mode_pid(layout: &Layout) -> Option<u32> {
    match user_mode_state(layout) {
        UserModeState::Running { pid } => Some(pid),
        _ => None,
    }
}

pub fn user_mode_start(
    layout: &Layout,
    config: &Path,
    admin_addr: &str,
) -> Result<u32, String> {
    user_mode_stop(layout)?;
    layout.ensure_dirs().map_err(|e| {
        format!("无法创建数据目录 {}: {e}", layout.data_dir.display())
    })?;
    let exe = exe_path();
    let child = crate::win::util::spawn_detached(
        &exe,
        &[
            std::ffi::OsString::from("all-in-one"),
            std::ffi::OsString::from("--config"),
            config.as_os_str().to_os_string(),
        ],
        &[(
            "PINGWAF_DATA_DIR",
            layout.data_dir.as_os_str().to_os_string(),
        )],
        config.parent(),
        Some(&layout.log_user()),
    )
    .map_err(|e| format!("无法启动用户模式进程 {}: {e}", exe.display()))?;
    let pid = child.id();
    drop(child);
    let info = UserModeInfo {
        pid,
        config_path: config.display().to_string(),
        admin_addr: admin_addr.to_string(),
        started_at: crate::win::paths::unix_now(),
    };
    let body = serde_json::to_vec_pretty(&info)
        .map_err(|e| format!("无法序列化用户模式状态: {e}"))?;
    crate::win::config::write_atomic(&layout.user_mode_json(), &body)
        .map_err(|e| format!("无法写入用户模式状态文件: {e}"))?;
    Ok(pid)
}

/// Stops the user-mode process recorded in `run\user-mode.json`.
///
/// A stale record whose PID now belongs to an unrelated process is only
/// discarded — never terminated. When the process is ours but cannot be
/// stopped (access denied, or still alive after the grace period) the
/// state file is kept and an error is returned instead of claiming success.
pub fn user_mode_stop(layout: &Layout) -> Result<(), String> {
    let Some(info) = read_user_mode(layout) else {
        return Ok(());
    };
    match classify_process(info.pid) {
        ProcessIdentity::Ours => {
            let _ = kill_pid(info.pid);
            let deadline = Instant::now() + Duration::from_secs(5);
            while process_alive(info.pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            if process_alive(info.pid) {
                return Err(format!(
                    "无法终止用户模式进程 PID {}（权限不足或进程未响应）；请以相同权限运行，或手工结束该进程后重试",
                    info.pid
                ));
            }
        },
        ProcessIdentity::Unreachable => {
            return Err(format!(
                "无法确认用户模式进程 PID {} 是否属于 PingWAF（权限不足，无法查询该进程）；请以启动它的同一权限运行，或手工结束该进程后重试",
                info.pid
            ));
        },
        // Stale record: the process is gone or its PID was reused by an
        // unrelated process. Only the record is discarded.
        ProcessIdentity::Other | ProcessIdentity::Gone => {},
    }
    let _ = std::fs::remove_file(layout.user_mode_json());
    Ok(())
}

// ───────────────────────── firewall ─────────────────────────

/// Rule name for a port: the console port gets the `Console` prefix, every
/// other port the `Data` prefix.
pub fn firewall_rule_name(port: u16, admin_port: u16) -> String {
    if port == admin_port {
        format!("PingWAF Console (TCP {port})")
    } else {
        format!("PingWAF Data (TCP {port})")
    }
}

/// Adds inbound allow rules for the given ports, scoped to `pingwaf.exe`.
pub fn firewall_add(
    ports: &[u16],
    admin_port: u16,
    exe: &Path,
) -> Result<Vec<String>, String> {
    let mut added = Vec::new();
    for port in ports {
        let name = firewall_rule_name(*port, admin_port);
        let port_str = port.to_string();
        let program = format!("program={}", exe.display());
        let output = run_hidden(
            "netsh",
            &[
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={name}"),
                "dir=in",
                "action=allow",
                &program,
                &format!("localport={port_str}"),
                "protocol=TCP",
                "profile=any",
                "enable=yes",
            ],
        )
        .ok_or_else(|| "无法运行 netsh（防火墙配置失败）".to_string())?;
        if !output.status.success() {
            let text = String::from_utf8_lossy(&output.stderr);
            let text = text.trim();
            let hint = if text.contains("拒绝访问")
                || text.to_ascii_lowercase().contains("access is denied")
            {
                "（需要管理员权限）"
            } else {
                ""
            };
            return Err(format!("添加防火墙规则 {name} 失败{hint}: {text}"));
        }
        added.push(name);
    }
    Ok(added)
}

/// Removes every `PingWAF Console (TCP n)` / `PingWAF Data (TCP n)` rule.
pub fn firewall_remove_all() -> Result<Vec<String>, String> {
    let output = run_hidden(
        "netsh",
        &["advfirewall", "firewall", "show", "rule", "name=all"],
    )
    .ok_or_else(|| "无法运行 netsh".to_string())?;
    if !output.status.success() {
        return Err("查询防火墙规则失败（需要管理员权限）".to_string());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut names = Vec::new();
    for line in text.lines() {
        if let Some(pos) = line.find("PingWAF ") {
            let candidate = line[pos..].trim();
            let ours = (candidate.starts_with("PingWAF Console (TCP ")
                || candidate.starts_with("PingWAF Data (TCP "))
                && candidate.ends_with(')');
            if ours && !names.iter().any(|n| n == candidate) {
                names.push(candidate.to_string());
            }
        }
    }
    let mut removed = Vec::new();
    for name in names {
        let out = run_hidden(
            "netsh",
            &[
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &format!("name={name}"),
            ],
        );
        if out.is_some_and(|o| o.status.success()) {
            removed.push(name);
        }
    }
    Ok(removed)
}

/// Returns the rule names currently present for `ports`.
pub fn firewall_present(ports: &[u16], admin_port: u16) -> Vec<(String, bool)> {
    ports
        .iter()
        .map(|port| {
            let name = firewall_rule_name(*port, admin_port);
            let present = run_hidden(
                "netsh",
                &[
                    "advfirewall",
                    "firewall",
                    "show",
                    "rule",
                    &format!("name={name}"),
                ],
            )
            .is_some_and(|o| o.status.success());
            (name, present)
        })
        .collect()
}

// ───────────────────────── service host ─────────────────────────

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static CHILD_PID: AtomicU32 = AtomicU32::new(0);
static STATUS_HANDLE: AtomicPtr<core::ffi::c_void> =
    AtomicPtr::new(std::ptr::null_mut());
static HOST_NAME: OnceLock<String> = OnceLock::new();
static HOST_CONFIG: OnceLock<PathBuf> = OnceLock::new();

fn append_log(path: &Path, line: &str) {
    if let Ok(mut file) =
        OpenOptions::new().create(true).append(true).open(path)
    {
        let stamp = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
        let _ = writeln!(file, "{stamp} [service-host] {line}");
    }
}

fn report_status(state: u32, accepted: u32, exit_code: u32, wait_hint: u32) {
    use windows_sys::Win32::System::Services::{
        SERVICE_STATUS, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    };
    let handle = STATUS_HANDLE.load(Ordering::SeqCst);
    if handle.is_null() {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint,
    };
    // SAFETY: `handle` came from RegisterServiceCtrlHandlerExW and the
    // struct is fully initialized.
    unsafe {
        SetServiceStatus(handle, &status);
    }
}

unsafe extern "system" fn service_ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut core::ffi::c_void,
    _context: *mut core::ffi::c_void,
) -> u32 {
    use windows_sys::Win32::System::Services::{
        SERVICE_ACCEPT_STOP, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    };
    match control {
        SERVICE_CONTROL_STOP | 5 => {
            // SERVICE_CONTROL_SHUTDOWN = 5
            STOP_REQUESTED.store(true, Ordering::SeqCst);
            let pid = CHILD_PID.load(Ordering::SeqCst);
            if pid != 0 {
                let _ = kill_pid(pid);
            }
            report_status(3, 0, 0, 5000);
        },
        4 => {
            // SERVICE_CONTROL_INTERROGATE
            report_status(SERVICE_RUNNING, SERVICE_ACCEPT_STOP, 0, 0);
        },
        _ => {},
    }
    0
}

unsafe extern "system" fn console_ctrl_handler(control: u32) -> i32 {
    if matches!(control, 0 | 1 | 2 | 5 | 6) {
        STOP_REQUESTED.store(true, Ordering::SeqCst);
        let pid = CHILD_PID.load(Ordering::SeqCst);
        if pid != 0 {
            let _ = kill_pid(pid);
        }
        1
    } else {
        0
    }
}

unsafe extern "system" fn service_main(
    _argc: u32,
    _argv: *mut windows_sys::core::PWSTR,
) {
    use windows_sys::Win32::System::Services::{
        RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN,
        SERVICE_ACCEPT_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
        SERVICE_STOP_PENDING, SERVICE_STOPPED,
    };
    let name = HOST_NAME
        .get()
        .cloned()
        .unwrap_or_else(|| SERVICE_NAME.to_string());
    let wide = to_wide(&name);
    // SAFETY: NUL-terminated service name and a valid handler callback.
    let handle = unsafe {
        RegisterServiceCtrlHandlerExW(
            wide.as_ptr(),
            Some(service_ctrl_handler),
            std::ptr::null(),
        )
    };
    if handle.is_null() {
        return;
    }
    STATUS_HANDLE.store(handle, Ordering::SeqCst);
    report_status(SERVICE_START_PENDING, 0, 0, 3000);
    report_status(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        0,
        0,
    );

    let config = HOST_CONFIG
        .get()
        .cloned()
        .unwrap_or_else(|| Layout::new(None).config_path());
    supervise(&name, &config);

    report_status(SERVICE_STOP_PENDING, 0, 0, 3000);
    report_status(SERVICE_STOPPED, 0, 0, 0);
}

/// Runs the service host: SCM dispatcher when launched by the service
/// manager, foreground supervisor otherwise.
pub fn run_host(
    name: &str,
    config: &Path,
    console: bool,
) -> Result<(), String> {
    let _ = HOST_NAME.set(name.to_string());
    let _ = HOST_CONFIG.set(config.to_path_buf());
    if console {
        install_console_handler();
        println!(
            "PingWAF 前台监督模式（Ctrl+C 退出）；配置: {}",
            config.display()
        );
        supervise(name, config);
        return Ok(());
    }

    use windows_sys::Win32::System::Services::{
        SERVICE_TABLE_ENTRYW, StartServiceCtrlDispatcherW,
    };
    let wide_name = to_wide(name);
    let mut table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: wide_name.as_ptr() as *mut u16,
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: table is NULL-terminated and valid for the call, which blocks
    // for the whole service lifetime.
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_mut_ptr()) };
    if ok == 0 {
        let err = last_error_code();
        if err == 1063 {
            // Not started by the SCM (interactive run): degrade to a console
            // supervisor so the same binary is testable by hand.
            install_console_handler();
            println!(
                "未由服务管理器启动，进入前台监督模式（Ctrl+C 退出）；配置: {}",
                config.display()
            );
            supervise(name, config);
            return Ok(());
        }
        return Err(format!(
            "服务控制调度器启动失败（错误 {err}）: {}",
            last_error_text()
        ));
    }
    Ok(())
}

fn install_console_handler() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    // SAFETY: installs a process-wide handler valid for the whole process.
    unsafe {
        SetConsoleCtrlHandler(Some(console_ctrl_handler), 1);
    }
}

fn spawn_child(
    name: &str,
    config: &Path,
) -> Result<crate::win::util::DetachedChild, String> {
    let layout = Layout::from_args(None, Some(config));
    let exe = exe_path();
    crate::win::util::spawn_detached(
        &exe,
        &[
            std::ffi::OsString::from("all-in-one"),
            std::ffi::OsString::from("--config"),
            config.as_os_str().to_os_string(),
        ],
        &[
            ("PINGWAF_SERVICE_CHILD", std::ffi::OsString::from("1")),
            ("PINGWAF_SERVICE_NAME", std::ffi::OsString::from(name)),
            (
                "PINGWAF_DATA_DIR",
                layout.data_dir.as_os_str().to_os_string(),
            ),
        ],
        config.parent(),
        Some(&layout.log_service()),
    )
}

fn supervise(name: &str, config: &Path) {
    let layout = Layout::from_args(None, Some(config));
    let log_path = layout.log_service();
    let _ = layout.ensure_dirs();
    let delays_ms = [1_000u64, 2_000, 4_000, 8_000];
    let mut backoff_idx = 0usize;
    const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        rotate_log(&log_path, MAX_LOG_BYTES, 3);
        let started = Instant::now();
        let mut child = match spawn_child(name, config) {
            Ok(child) => child,
            Err(err) => {
                append_log(&log_path, &format!("无法启动工作进程: {err}"));
                sleep_interruptible(Duration::from_secs(2));
                continue;
            },
        };
        let pid = child.id();
        CHILD_PID.store(pid, Ordering::SeqCst);
        append_log(
            &log_path,
            &format!("工作进程已启动 pid={pid} config={}", config.display()),
        );

        let exit_code: i32 = loop {
            if STOP_REQUESTED.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                break -1;
            }
            if let Some(code) = child.try_wait() {
                break code as i32;
            }
            std::thread::sleep(Duration::from_millis(150));
        };
        CHILD_PID.store(0, Ordering::SeqCst);
        if STOP_REQUESTED.load(Ordering::SeqCst) {
            append_log(&log_path, "收到停止请求，监督器退出");
            break;
        }
        let uptime = started.elapsed();
        append_log(
            &log_path,
            &format!(
                "工作进程退出 pid={pid} code={exit_code} uptime={}s",
                uptime.as_secs()
            ),
        );
        let delay = if exit_code == RESTART_EXIT_CODE
            || uptime >= Duration::from_secs(30)
        {
            backoff_idx = 0;
            Duration::from_millis(300)
        } else {
            let ms = delays_ms[backoff_idx.min(delays_ms.len() - 1)];
            if backoff_idx + 1 < delays_ms.len() {
                backoff_idx += 1;
            }
            Duration::from_millis(ms)
        };
        append_log(
            &log_path,
            &format!("将在 {}ms 后重启工作进程", delay.as_millis()),
        );
        sleep_interruptible(delay);
    }
}

fn sleep_interruptible(total: Duration) {
    let deadline = Instant::now() + total;
    while Instant::now() < deadline && !STOP_REQUESTED.load(Ordering::SeqCst) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

/// Joins a service status line for `pingwaf service status`.
///
/// `service` is the result of querying the service manager: `Ok(None)`
/// means no service is installed (user-mode fallback is relevant), while
/// `Err` means the service state could not be queried (usually not
/// elevated) and must not be reported as "not installed".
pub fn status_json(
    service: Result<Option<&ServiceStatusInfo>, &str>,
    layout: &Layout,
    admin_addr: &str,
    tls: bool,
    timeout: Duration,
) -> serde_json::Value {
    let user_state = user_mode_state(layout);
    // The recorded PID of an unreachable process is still reported so the
    // caller can tell "cannot tell" apart from "not running".
    let user_reported_pid = user_state.pid();
    let healthy = crate::win::net::probe_health(admin_addr, tls, timeout)
        .map(|probe| probe.healthy())
        .unwrap_or(false);
    let user_state_label = match user_state {
        UserModeState::Running { .. } => "running_user_mode",
        UserModeState::Unreachable { .. } => "unreachable_user_mode",
        UserModeState::NotRunning => "stopped",
    };
    let (installed, mode, state, pid) = match service {
        Ok(Some(info)) if info.installed => (
            Some(true),
            "service",
            match info.state {
                ServiceState::Running => "running",
                ServiceState::Stopped => "stopped",
                ServiceState::StartPending => "start_pending",
                ServiceState::StopPending => "stop_pending",
                ServiceState::Paused => "paused",
                _ => "unknown",
            },
            Some(info.pid),
        ),
        Ok(_) => (Some(false), "user", user_state_label, user_reported_pid),
        // "installed" is unknown, not false: null makes that explicit to
        // JSON consumers instead of claiming no service exists.
        Err(_) => (
            None,
            "unknown",
            match user_state {
                UserModeState::NotRunning => "unknown",
                _ => user_state_label,
            },
            user_reported_pid,
        ),
    };
    let mut value = serde_json::json!({
        "installed": installed,
        "mode": mode,
        "state": state,
        "pid": pid,
        "admin_addr": admin_addr,
        "healthy": healthy,
        "user_mode_state": user_state.tag(),
    });
    if let Err(err) = service {
        value["service_error"] = serde_json::Value::String(err.to_string());
    }
    value
}

/// Human description of the `(mode, state)` pair from [`status_json`].
pub fn describe_status(json: &serde_json::Value) -> String {
    match (
        json["mode"].as_str().unwrap_or(""),
        json["state"].as_str().unwrap_or(""),
    ) {
        ("service", "running") => "Windows 服务运行中".to_string(),
        ("service", "stopped") => "Windows 服务已停止".to_string(),
        ("service", "start_pending") => "Windows 服务正在启动".to_string(),
        ("service", "stop_pending") => "Windows 服务正在停止".to_string(),
        ("user", "running_user_mode") => "运行中（用户模式）".to_string(),
        ("unknown", "running_user_mode") => {
            "运行中（用户模式；Windows 服务状态未知）".to_string()
        },
        ("user" | "unknown", "unreachable_user_mode") => {
            let pid = json["pid"]
                .as_u64()
                .map(|pid| pid.to_string())
                .unwrap_or_else(|| "?".to_string());
            format!(
                "无法确定（用户模式进程 PID {pid} 权限更高，无法查询；请以相同权限运行）"
            )
        },
        ("unknown", _) => "无法确定（查询 Windows 服务失败）".to_string(),
        _ => "未运行".to_string(),
    }
}

/// Parses `--firewall 9080,80,443` into unique ports.
pub fn parse_ports(raw: &str) -> Result<Vec<u16>, String> {
    let mut ports = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let port: u16 =
            part.parse().map_err(|_| format!("端口 {part:?} 无效"))?;
        if port == 0 {
            return Err("端口必须大于 0".to_string());
        }
        if !ports.contains(&port) {
            ports.push(port);
        }
    }
    if ports.is_empty() {
        return Err("--firewall 未包含任何有效端口".to_string());
    }
    Ok(ports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_labels_are_chinese() {
        assert_eq!(ServiceState::Running.label(), "运行中");
        assert_eq!(ServiceState::Stopped.label(), "已停止");
        assert_eq!(ServiceState::from(4), ServiceState::Running);
        assert_eq!(ServiceState::from(1), ServiceState::Stopped);
        assert_eq!(ServiceState::from(99), ServiceState::Other(99));
    }

    #[test]
    fn firewall_names_distinguish_console_and_data() {
        assert_eq!(
            firewall_rule_name(9080, 9080),
            "PingWAF Console (TCP 9080)"
        );
        assert_eq!(firewall_rule_name(80, 9080), "PingWAF Data (TCP 80)");
    }

    #[test]
    fn parse_ports_deduplicates_and_validates() {
        assert_eq!(
            parse_ports("9080, 80,80,443").expect("ports"),
            vec![9080, 80, 443]
        );
        assert!(parse_ports("").is_err());
        assert!(parse_ports("abc").is_err());
        assert!(parse_ports("0").is_err());
    }

    #[test]
    fn describe_status_maps_states() {
        let running =
            serde_json::json!({"mode": "service", "state": "running"});
        assert_eq!(describe_status(&running), "Windows 服务运行中");
        let user =
            serde_json::json!({"mode": "user", "state": "running_user_mode"});
        assert_eq!(describe_status(&user), "运行中（用户模式）");
        let stopped = serde_json::json!({"mode": "user", "state": "stopped"});
        assert_eq!(describe_status(&stopped), "未运行");
        let unknown =
            serde_json::json!({"mode": "unknown", "state": "unknown"});
        assert!(describe_status(&unknown).contains("查询 Windows 服务失败"));
        let unknown_user = serde_json::json!({
            "mode": "unknown",
            "state": "running_user_mode"
        });
        assert!(describe_status(&unknown_user).contains("用户模式"));
    }

    #[test]
    fn describe_status_reports_unreachable_user_mode() {
        let unreachable = serde_json::json!({
            "mode": "user",
            "state": "unreachable_user_mode",
            "pid": 4321
        });
        let text = describe_status(&unreachable);
        assert!(text.contains("无法确定"), "{text}");
        assert!(text.contains("4321"), "{text}");
        // Never folded into "not running".
        assert_ne!(text, "未运行");
        let unknown_service = serde_json::json!({
            "mode": "unknown",
            "state": "unreachable_user_mode",
            "pid": 99
        });
        assert!(describe_status(&unknown_service).contains("无法确定"));
    }

    #[test]
    fn process_identity_is_three_state() {
        let ours = ProcessImage::Image(PathBuf::from(
            r"C:\Program Files\PingWAF\pingwaf.exe",
        ));
        let other = ProcessImage::Image(PathBuf::from(
            r"C:\Windows\System32\lsass.exe",
        ));
        assert_eq!(
            classify_probe(ours, "pingwaf.exe", None),
            ProcessIdentity::Ours
        );
        assert_eq!(
            classify_probe(other, "pingwaf.exe", None),
            ProcessIdentity::Other
        );
        assert_eq!(
            classify_probe(ProcessImage::Gone, "pingwaf.exe", None),
            ProcessIdentity::Gone
        );
        // Access denied must never be folded into "gone / stale".
        assert_eq!(
            classify_probe(ProcessImage::AccessDenied, "pingwaf.exe", None),
            ProcessIdentity::Unreachable
        );
    }

    #[test]
    fn classify_probe_matches_full_path() {
        let expected = PathBuf::from(r"C:\Program Files\PingWAF\pingwaf.exe");
        // Exact path, case-insensitive, and the \\?\ extended form.
        let exact = ProcessImage::Image(PathBuf::from(
            r"C:\Program Files\PingWAF\pingwaf.exe",
        ));
        assert_eq!(
            classify_probe(exact, "pingwaf.exe", Some(&expected)),
            ProcessIdentity::Ours
        );
        let mixed_case = ProcessImage::Image(PathBuf::from(
            r"c:\program files\pingwaf\PINGWAF.EXE",
        ));
        assert_eq!(
            classify_probe(mixed_case, "pingwaf.exe", Some(&expected)),
            ProcessIdentity::Ours
        );
        let extended = ProcessImage::Image(PathBuf::from(
            r"\\?\C:\Program Files\PingWAF\pingwaf.exe",
        ));
        assert_eq!(
            classify_probe(extended, "pingwaf.exe", Some(&expected)),
            ProcessIdentity::Ours
        );
    }

    #[test]
    fn classify_probe_rejects_same_name_other_directory() {
        let expected = PathBuf::from(r"C:\Program Files\PingWAF\pingwaf.exe");
        let impostor = ProcessImage::Image(PathBuf::from(
            r"C:\Users\attacker\Downloads\pingwaf.exe",
        ));
        assert_eq!(
            classify_probe(impostor, "pingwaf.exe", Some(&expected)),
            ProcessIdentity::Other
        );
    }

    #[test]
    fn classify_probe_rejects_name_mismatch() {
        let expected = PathBuf::from(r"C:\Program Files\PingWAF\pingwaf.exe");
        let other = ProcessImage::Image(PathBuf::from(
            r"C:\Program Files\PingWAF\pingwaf-helper.exe",
        ));
        assert_eq!(
            classify_probe(other, "pingwaf.exe", Some(&expected)),
            ProcessIdentity::Other
        );
    }

    #[test]
    fn classify_probe_falls_back_to_name_when_not_comparable() {
        // No expected path resolved: keep the file-name rule.
        let image = ProcessImage::Image(PathBuf::from(
            r"C:\Users\attacker\Downloads\pingwaf.exe",
        ));
        assert_eq!(
            classify_probe(image.clone(), "pingwaf.exe", None),
            ProcessIdentity::Ours
        );
        // Bare file name on either side is not comparable either.
        let bare = ProcessImage::Image(PathBuf::from("pingwaf.exe"));
        assert_eq!(
            classify_probe(bare, "pingwaf.exe", None),
            ProcessIdentity::Ours
        );
    }

    #[test]
    fn user_mode_state_tags_are_stable() {
        assert_eq!(UserModeState::NotRunning.tag(), "not_running");
        assert_eq!(UserModeState::NotRunning.pid(), None);
        assert_eq!(UserModeState::Running { pid: 7 }.tag(), "running");
        assert_eq!(UserModeState::Running { pid: 7 }.pid(), Some(7));
        assert_eq!(UserModeState::Unreachable { pid: 8 }.tag(), "unreachable");
        assert_eq!(UserModeState::Unreachable { pid: 8 }.pid(), Some(8));
    }
}
