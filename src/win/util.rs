//! Small Windows helpers shared by the setup wizard, service host, doctor and
//! the tray control center.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// NUL-terminated UTF-16 string for Win32 `W` APIs.
pub fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decodes a NUL-terminated UTF-16 buffer (without the terminator).
#[cfg(test)]
pub fn from_wide(buffer: &[u16]) -> String {
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

/// Quotes one argument following the MSVCRT command-line rules, the same
/// rules `CommandLineToArgvW` (and the Rust runtime) use to split argv.
/// Used where a command line is stored as text, e.g. the service `binPath`.
pub fn quote_arg_str(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            },
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(c);
            },
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// True when the current process can manage Windows services (elevated).
pub fn can_manage_services() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Services::{
            CloseServiceHandle, OpenSCManagerW, SC_MANAGER_ALL_ACCESS,
        };
        // SAFETY: opening the local service manager with a NULL machine and
        // database name is the documented way to query our own privileges.
        let handle = unsafe {
            OpenSCManagerW(
                std::ptr::null(),
                std::ptr::null(),
                SC_MANAGER_ALL_ACCESS,
            )
        };
        if handle.is_null() {
            false
        } else {
            // SAFETY: `handle` was just returned by OpenSCManagerW.
            unsafe {
                CloseServiceHandle(handle);
            }
            true
        }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Path of the directory containing the running executable.
pub fn exe_dir() -> PathBuf {
    crate::win::paths::exe_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Runs a short-lived console tool without flashing a window, capturing its
/// output. `None` when the tool cannot be spawned.
pub fn run_hidden(program: &str, args: &[&str]) -> Option<Output> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.output().ok()
}

/// True when a process with `pid` is still running. A process that exists
/// but cannot be opened (e.g. it runs elevated) is reported as alive: the
/// caller must not mistake "access denied" for "already gone".
pub fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, WAIT_TIMEOUT,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
        };
        if pid == 0 {
            return false;
        }
        // WaitForSingleObject needs SYNCHRONIZE on the handle; asking only
        // for QUERY_LIMITED_INFORMATION makes the wait fail with WAIT_FAILED.
        const SYNCHRONIZE: u32 = 0x0010_0000;
        // SAFETY: querying a process handle does not mutate any state; the
        // handle is closed on every path below.
        unsafe {
            let handle = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
                0,
                pid,
            );
            if handle.is_null() {
                let err =
                    std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                // ERROR_ACCESS_DENIED: the PID exists but belongs to a more
                // privileged process. Any other error (e.g. invalid
                // parameter for a free PID) means it is not running.
                return err == ERROR_ACCESS_DENIED as i32;
            }
            let wait = WaitForSingleObject(handle, 0);
            CloseHandle(handle);
            wait == WAIT_TIMEOUT
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// Result of identifying the executable behind a PID.
///
/// Windows reuses PIDs aggressively, so a recorded PID is only safe to
/// terminate when its image path could be read and matches ours. Access
/// denied means the process exists under a more privileged account and its
/// identity cannot be verified — callers must keep any recorded state and
/// report an error instead of treating it as stale or as ours.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum ProcessImage {
    Image(std::path::PathBuf),
    /// No live process with that PID.
    Gone,
    /// The process exists but cannot be queried (access denied).
    AccessDenied,
}

/// Probes the image path of a PID with three outcomes so callers can tell
/// a dead process apart from one they are not allowed to inspect.
pub fn probe_process_image(pid: u32) -> ProcessImage {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        };
        if pid == 0 {
            return ProcessImage::Gone;
        }
        // SAFETY: the handle is closed on every path; `buf` is a writable
        // buffer whose capacity is passed in `len`.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                let err =
                    std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                return if err == ERROR_ACCESS_DENIED as i32 {
                    ProcessImage::AccessDenied
                } else {
                    ProcessImage::Gone
                };
            }
            let mut buf = vec![0u16; 32 * 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                handle,
                0,
                buf.as_mut_ptr(),
                &mut len,
            );
            CloseHandle(handle);
            if ok == 0 {
                // The handle opened, so the process exists; failing to read
                // its path must never be mistaken for "stale PID".
                return ProcessImage::AccessDenied;
            }
            buf.truncate(len as usize);
            ProcessImage::Image(std::path::PathBuf::from(
                std::ffi::OsString::from_wide(&buf),
            ))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        ProcessImage::Gone
    }
}

/// Terminates a process by PID. Returns `true` when the process is gone.
pub fn kill_pid(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        if pid == 0 {
            return false;
        }
        // SAFETY: the handle is closed below; terminating a PID we started
        // (recorded in `run\user-mode.json`) is the documented stop path.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                return !process_alive(pid);
            }
            let ok = TerminateProcess(handle, 1);
            CloseHandle(handle);
            ok != 0
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}

/// Opens a URL or file with the Windows shell (default browser).
pub fn open_target(target: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = to_wide("open");
        let file = to_wide(target);
        // SAFETY: all pointers are NUL-terminated UTF-16 buffers that live
        // for the duration of the call; shell execute is the documented way
        // to hand a URL to the default browser.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // Per the documentation a value > 32 means success.
        if result as isize > 32 {
            Ok(())
        } else {
            Err(format!(
                "无法打开 {target}（ShellExecute 返回 {}）",
                result as isize
            ))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Err("打开浏览器仅支持 Windows".to_string())
    }
}

/// Rotates `path` to `<path>.1` .. `<path>.3` when it exceeds `max_bytes`.
pub fn rotate_log(path: &Path, max_bytes: u64, keep: usize) {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size <= max_bytes {
        return;
    }
    for index in (1..keep).rev() {
        let from = numbered_log(path, index);
        let to = numbered_log(path, index + 1);
        if from.exists() {
            let _ = std::fs::remove_file(&to);
            let _ = std::fs::rename(&from, &to);
        }
    }
    let first = numbered_log(path, 1);
    let _ = std::fs::remove_file(&first);
    let _ = std::fs::rename(path, &first);
}

fn numbered_log(path: &Path, index: usize) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

/// Returns the last `max_lines` lines of a text file (empty when unreadable).
#[cfg(test)]
pub fn tail_file(path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].iter().map(|l| l.to_string()).collect()
}

/// Formats a byte count for display.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Quotes one argument following the MSVCRT command-line rules, the same
/// rules the Rust runtime applies when it parses `GetCommandLineW`.
#[cfg(windows)]
pub fn quote_windows_arg(arg: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<u16> = arg.encode_wide().collect();
    let needs_quotes = units.is_empty()
        || units
            .iter()
            .any(|&c| matches!(c, 0x20 | 0x09 | 0x0a | 0x0b | 0x22));
    if !needs_quotes {
        return units;
    }
    use std::iter::repeat_n;
    let mut out: Vec<u16> = Vec::with_capacity(units.len() + 2);
    out.push(u16::from(b'"'));
    let mut backslashes = 0usize;
    for &unit in &units {
        if unit == u16::from(b'\\') {
            backslashes += 1;
        } else if unit == u16::from(b'"') {
            out.extend(repeat_n(u16::from(b'\\'), backslashes * 2 + 1));
            out.push(unit);
            backslashes = 0;
        } else {
            out.extend(repeat_n(u16::from(b'\\'), backslashes));
            backslashes = 0;
            out.push(unit);
        }
    }
    out.extend(repeat_n(u16::from(b'\\'), backslashes * 2));
    out.push(u16::from(b'"'));
    out
}

#[cfg(windows)]
fn build_command_line(program: &Path, args: &[std::ffi::OsString]) -> Vec<u16> {
    let mut line = quote_windows_arg(program.as_os_str());
    for arg in args {
        line.push(u16::from(b' '));
        line.extend(quote_windows_arg(arg.as_os_str()));
    }
    line.push(0);
    line
}

/// Builds a Unicode environment block: the current environment with `envs`
/// applied on top (case-insensitive keys), sorted as the Win32 API requires.
#[cfg(windows)]
fn build_env_block(envs: &[(&str, std::ffi::OsString)]) -> Vec<u16> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    let mut entries: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (key, value) in envs {
        let key_os = OsString::from(key);
        if let Some(slot) = entries
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(&key_os))
        {
            slot.1 = value.clone();
        } else {
            entries.push((key_os, value.clone()));
        }
    }
    entries.sort_by(|a, b| {
        a.0.to_string_lossy()
            .to_lowercase()
            .cmp(&b.0.to_string_lossy().to_lowercase())
    });
    let mut block: Vec<u16> = Vec::new();
    for (key, value) in &entries {
        block.extend(key.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// A detached child process started by [`spawn_detached`].
#[cfg(windows)]
pub struct DetachedChild {
    pid: u32,
    process: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl DetachedChild {
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Returns the exit code when the process has already exited.
    pub fn try_wait(&mut self) -> Option<u32> {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: `self.process` is a live process handle owned by `self`.
        let wait = unsafe { WaitForSingleObject(self.process, 0) };
        if wait == WAIT_OBJECT_0 {
            self.exit_code()
        } else {
            None
        }
    }

    /// Blocks until the process exits and returns its exit code.
    pub fn wait(&mut self) -> Option<u32> {
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: INFINITE (0xFFFF_FFFF) waits for the process to terminate.
        unsafe {
            WaitForSingleObject(self.process, 0xFFFF_FFFF);
        }
        self.exit_code()
    }

    /// Terminates the process.
    pub fn kill(&mut self) -> bool {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        // SAFETY: CreateProcessW returns a handle with PROCESS_TERMINATE.
        unsafe { TerminateProcess(self.process, 1) != 0 }
    }

    fn exit_code(&self) -> Option<u32> {
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;
        let mut code: u32 = 0;
        // SAFETY: `code` is a valid out-pointer for the duration of the call.
        let ok = unsafe { GetExitCodeProcess(self.process, &mut code) };
        if ok == 0 { None } else { Some(code) }
    }
}

#[cfg(windows)]
impl Drop for DetachedChild {
    fn drop(&mut self) {
        // SAFETY: closes the process handle exactly once.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.process);
        }
    }
}

/// Owns a raw handle for the duration of a spawn call.
#[cfg(windows)]
struct OwnedHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: closes a handle created by CreateFileW exactly once.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Starts `program` detached and, critically, without inheriting any handle
/// of the caller except the NUL device and (optionally) `log_file`.
///
/// `std::process::Command` lets the child inherit every inheritable handle of
/// the parent. When the caller's stdout is a pipe (`pingwaf service start |
/// ...`, PowerShell capture, CI steps) a long-lived child would keep the pipe
/// open and hang the pipeline even after the parent exits. A
/// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` restricts inheritance to the listed
/// handles ([`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`]).
///
/// `log_file` receives the child's stdout and stderr in append mode; when it
/// is `None` both streams go to NUL.
#[cfg(windows)]
pub fn spawn_detached(
    program: &Path,
    args: &[std::ffi::OsString],
    envs: &[(&str, std::ffi::OsString)],
    cwd: Option<&Path>,
    log_file: Option<&Path>,
) -> Result<DetachedChild, String> {
    // `config.parent()` is `Some("")` for a bare file name; CreateProcessW
    // rejects an empty `lpCurrentDirectory` with ERROR_DIRECTORY.
    let cwd = cwd.filter(|dir| !dir.as_os_str().is_empty());
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_ALWAYS, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
        CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
        STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        UpdateProcThreadAttribute,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let inherit_sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let open_handle = |path: &[u16],
                       access: u32,
                       disposition: u32|
     -> Result<HANDLE, String> {
        // SAFETY: `path` is NUL-terminated and `inherit_sa` outlives the call.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &inherit_sa,
                disposition,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(handle)
        }
    };

    let nul_path = to_wide("NUL");
    let stdin_handle =
        OwnedHandle(open_handle(&nul_path, GENERIC_READ, OPEN_EXISTING)?);
    let (stdout_handle, stderr_handle) = match log_file {
        Some(path) => {
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let out = open_handle(&wide, FILE_APPEND_DATA, OPEN_ALWAYS)
                .map_err(|e| {
                    format!("无法打开日志文件 {}: {e}", path.display())
                })?;
            let err = open_handle(&wide, FILE_APPEND_DATA, OPEN_ALWAYS)
                .map_err(|e| {
                    format!("无法打开日志文件 {}: {e}", path.display())
                })?;
            (OwnedHandle(out), OwnedHandle(err))
        },
        None => (
            OwnedHandle(open_handle(&nul_path, GENERIC_WRITE, OPEN_EXISTING)?),
            OwnedHandle(open_handle(&nul_path, GENERIC_WRITE, OPEN_EXISTING)?),
        ),
    };

    // Attribute list restricted to exactly the three standard handles.
    let mut attr_size: usize = 0;
    // SAFETY: probing for the required buffer size is the documented usage.
    unsafe {
        InitializeProcThreadAttributeList(
            std::ptr::null_mut(),
            1,
            0,
            &mut attr_size,
        );
    }
    if attr_size == 0 {
        return Err("无法获取进程属性列表大小".to_string());
    }
    let mut storage: Vec<usize> =
        vec![0; attr_size.div_ceil(std::mem::size_of::<usize>())];
    let attr_list = storage.as_mut_ptr().cast::<c_void>();
    // SAFETY: `storage` is pointer-aligned and at least `attr_size` bytes.
    if unsafe {
        InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size)
    } == 0
    {
        return Err(format!(
            "初始化进程属性列表失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    let handles: [HANDLE; 3] =
        [stdin_handle.0, stdout_handle.0, stderr_handle.0];
    // SAFETY: `attr_list` is initialized; `handles` stays alive for the call.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast::<c_void>(),
            std::mem::size_of_val(&handles),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if updated == 0 {
        let err = std::io::Error::last_os_error();
        // SAFETY: `attr_list` was initialized above.
        unsafe {
            DeleteProcThreadAttributeList(attr_list);
        }
        return Err(format!("设置句柄继承列表失败: {err}"));
    }

    // SAFETY: STARTUPINFOEXW is a plain-old-data Win32 structure.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_USESHOWWINDOW;
    startup.StartupInfo.wShowWindow = SW_HIDE as u16;
    startup.StartupInfo.hStdInput = stdin_handle.0;
    startup.StartupInfo.hStdOutput = stdout_handle.0;
    startup.StartupInfo.hStdError = stderr_handle.0;
    startup.lpAttributeList = attr_list;

    let program_wide: Vec<u16> = program
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut command_line = build_command_line(program, args);
    let env_block = if envs.is_empty() {
        Vec::new()
    } else {
        build_env_block(envs)
    };
    let env_ptr: *const c_void = if env_block.is_empty() {
        std::ptr::null()
    } else {
        env_block.as_ptr().cast::<c_void>()
    };
    let cwd_wide: Vec<u16> = cwd
        .map(|dir| {
            dir.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        })
        .unwrap_or_default();
    let cwd_ptr = if cwd_wide.is_empty() {
        std::ptr::null()
    } else {
        cwd_wide.as_ptr()
    };

    // SAFETY: PROCESS_INFORMATION is a plain-old-data Win32 structure.
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let flags = DETACHED_PROCESS
        | CREATE_NEW_PROCESS_GROUP
        | CREATE_NO_WINDOW
        | CREATE_UNICODE_ENVIRONMENT
        | EXTENDED_STARTUPINFO_PRESENT;
    // SAFETY: every pointer refers to a live buffer that outlives this call;
    // only the handles in the attribute list (plus none inherited from the
    // parent) are inherited by the child.
    let created = unsafe {
        CreateProcessW(
            program_wide.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            flags,
            env_ptr,
            cwd_ptr,
            &startup.StartupInfo,
            &mut info,
        )
    };
    // SAFETY: `attr_list` was initialized above and is no longer needed.
    unsafe {
        DeleteProcThreadAttributeList(attr_list);
    }
    if created == 0 {
        return Err(format!(
            "无法启动进程 {}: {}",
            program.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `info.hThread` is a fresh handle returned by CreateProcessW.
    unsafe {
        CloseHandle(info.hThread);
    }
    Ok(DetachedChild {
        pid: info.dwProcessId,
        process: info.hProcess,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_arg_str_follows_the_same_msvcrt_rules() {
        assert_eq!(quote_arg_str("plain"), "plain");
        assert_eq!(quote_arg_str("a b"), "\"a b\"");
        assert_eq!(quote_arg_str(""), "\"\"");
        assert_eq!(quote_arg_str("a\\\"b"), r#""a\\\"b""#);
        assert_eq!(quote_arg_str("a b\\"), r#""a b\\""#);
        assert_eq!(
            quote_arg_str(r"C:\Program Files\PingWAF"),
            r#""C:\Program Files\PingWAF""#
        );
    }

    #[cfg(windows)]
    #[test]
    fn quote_windows_arg_matches_msvcrt_rules() {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStringExt;
        let quote = |value: &str| {
            let wide = quote_windows_arg(OsStr::new(value));
            std::ffi::OsString::from_wide(&wide)
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote("a b"), "\"a b\"");
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("a\\\"b"), r#""a\\\"b""#);
        assert_eq!(quote("a b\\"), r#""a b\\""#);
        assert_eq!(
            quote(r"C:\Program Files\PingWAF"),
            r#""C:\Program Files\PingWAF""#
        );
    }

    #[cfg(windows)]
    #[test]
    fn spawn_detached_captures_log_env_and_exit_code() {
        let dir = std::env::temp_dir()
            .join(format!("pingwaf-spawn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let log = dir.join("out.log");
        let cmd = std::env::var_os("ComSpec")
            .unwrap_or_else(|| std::ffi::OsString::from("cmd.exe"));
        let mut child = match spawn_detached(
            Path::new(&cmd),
            &[
                std::ffi::OsString::from("/C"),
                std::ffi::OsString::from(
                    "echo pingwaf-detached %PINGWAF_TEST_VAR% & exit /b 7",
                ),
            ],
            &[("PINGWAF_TEST_VAR", std::ffi::OsString::from("ok"))],
            Some(&dir),
            Some(&log),
        ) {
            Ok(child) => child,
            Err(err) => panic!("spawn failed: {err}"),
        };
        assert!(child.id() > 0);
        assert_eq!(child.wait(), Some(7));
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            text.contains("pingwaf-detached ok"),
            "log content was: {text:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wide_roundtrip_handles_chinese() {
        let wide = to_wide("PingWAF 控制中心");
        assert_eq!(*wide.last().unwrap_or(&1), 0);
        assert_eq!(from_wide(&wide), "PingWAF 控制中心");
    }

    #[test]
    fn human_size_formats_units() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(10 * 1024 * 1024), "10.0 MB");
    }

    #[test]
    fn log_rotation_keeps_numbered_copies() {
        let dir = std::env::temp_dir()
            .join(format!("pingwaf-log-rotate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let log = dir.join("app.log");
        std::fs::write(&log, vec![b'a'; 32]).expect("write");
        rotate_log(&log, 16, 3);
        assert!(!log.exists());
        assert!(numbered_log(&log, 1).exists());
        std::fs::write(&log, vec![b'b'; 32]).expect("write");
        rotate_log(&log, 16, 3);
        assert!(numbered_log(&log, 1).exists());
        assert!(numbered_log(&log, 2).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tail_file_returns_last_lines() {
        let dir = std::env::temp_dir()
            .join(format!("pingwaf-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("x.log");
        std::fs::write(&path, "a\nb\nc\nd\n").expect("write");
        assert_eq!(tail_file(&path, 2), vec!["c", "d"]);
        assert!(tail_file(&dir.join("missing.log"), 2).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
