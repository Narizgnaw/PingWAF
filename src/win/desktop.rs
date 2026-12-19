//! `pingwaf desktop`: the tray control center (PingWAF 控制中心).
//!
//! A single Win32 message pump owns one hidden-to-tray window, a notification
//! area icon with a live context menu and a small native window with status
//! and one-click actions (open console, start/stop/restart, diagnose, logs,
//! data directory). Every action shells out to the same `pingwaf.exe`
//! subcommands the CLI uses, so behaviour cannot drift between the two.

// The Win32 UI entry points below are `unsafe fn`s whose bodies are Win32
// calls carrying per-call SAFETY comments; they mirror the platform callback
// signatures, so the operation stays unsafe for the whole function.
#![allow(unsafe_op_in_unsafe_fn)]

use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering,
};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    DEFAULT_GUI_FONT, GetStockObject, HDC, NULL_BRUSH, SetBkMode, SetTextColor,
    TRANSPARENT, UpdateWindow,
};
use windows_sys::Win32::System::Console::GetConsoleWindow;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CW_USEDEFAULT,
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, IDC_ARROW,
    IDI_APPLICATION, IMAGE_ICON, KillTimer, LR_LOADFROMFILE, LoadIconW,
    LoadImageW, MB_ICONINFORMATION, MB_OK, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, SW_HIDE,
    SW_SHOW, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, SetTimer,
    SetWindowTextW, ShowWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_KEYDOWN, WM_SETFONT, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};

use crate::cli::DesktopOpts;
use crate::win::config::WinConfig;
use crate::win::config::write_atomic;
use crate::win::net::probe_health;
use crate::win::paths::{Layout, SERVICE_NAME, exe_path, unix_now};
use crate::win::service::{
    ServiceState, UserModeState, service_status, user_mode_state,
};
use crate::win::util::{exe_dir, open_target, run_hidden, to_wide};

const WM_TRAY: u32 = 0x8001; // WM_APP + 1
const WM_CMD_DONE: u32 = 0x8002; // WM_APP + 2: async command finished

const ID_OPEN: usize = 101;
const ID_START: usize = 102;
const ID_STOP: usize = 103;
const ID_RESTART: usize = 104;
const ID_DOCTOR: usize = 105;
const ID_LOGS: usize = 106;
const ID_DATA: usize = 107;
const ID_AUTOSTART: usize = 108;
const ID_ABOUT: usize = 109;
const ID_EXIT: usize = 110;

const COLOR_OK: u32 = 0x003E_8E1E; // RGB(30,142,62)
const COLOR_ERR: u32 = 0x0025_30D9; // RGB(217,48,37)
const COLOR_WARN: u32 = 0x0000_8CE6; // RGB(230,140,0)
const COLOR_TEXT: u32 = 0x0024_2120; // RGB(32,33,36)

static HWND_MAIN: AtomicPtr<core::ffi::c_void> =
    AtomicPtr::new(std::ptr::null_mut());
static HWND_STATUS: AtomicPtr<core::ffi::c_void> =
    AtomicPtr::new(std::ptr::null_mut());
static HWND_INFO: AtomicPtr<core::ffi::c_void> =
    AtomicPtr::new(std::ptr::null_mut());
static HWND_BTN_START: AtomicPtr<core::ffi::c_void> =
    AtomicPtr::new(std::ptr::null_mut());
static HWND_BTN_STOP: AtomicPtr<core::ffi::c_void> =
    AtomicPtr::new(std::ptr::null_mut());
static TRAY_ICON: AtomicPtr<core::ffi::c_void> =
    AtomicPtr::new(std::ptr::null_mut());
static TRAY_ADDED: AtomicBool = AtomicBool::new(false);
static STATUS_COLOR: AtomicU32 = AtomicU32::new(COLOR_TEXT);
static SHOW_AUTOSTART: AtomicBool = AtomicBool::new(true);
/// True while a background start/stop/restart/diagnose worker is running;
/// the action buttons stay disabled and new commands are ignored.
static BUSY: AtomicBool = AtomicBool::new(false);
static CONFIG_PATH: OnceLock<PathBuf> = OnceLock::new();
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

struct TrayState {
    label: String,
    running: bool,
}

static SNAPSHOT: Mutex<TrayState> = Mutex::new(TrayState {
    label: String::new(),
    running: false,
});

static DESKTOP_INSTANCE_WRITTEN: AtomicUsize = AtomicUsize::new(0);

fn config_path() -> PathBuf {
    CONFIG_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| Layout::new(None).config_path())
}

fn data_dir() -> PathBuf {
    DATA_DIR
        .get()
        .cloned()
        .unwrap_or_else(|| Layout::new(None).data_dir)
}

fn version_text() -> String {
    crate::version::version_banner().to_string()
}

/// Starts the control center and blocks until the user chooses "退出".
pub fn run(opts: &DesktopOpts) -> Result<(), String> {
    // The binary is a console-subsystem executable; hide the console window
    // created by a desktop shortcut so the tray app never flashes a black box.
    #[allow(unused_unsafe)]
    unsafe {
        let console = GetConsoleWindow();
        if !console.is_null() {
            ShowWindow(console, SW_HIDE);
        }
    }

    let layout = Layout::from_args(None, opts.config.as_deref());
    let config = opts.config.clone().unwrap_or_else(|| layout.config_path());
    let _ = CONFIG_PATH.set(config.clone());
    let _ = DATA_DIR.set(layout.data_dir.clone());
    SHOW_AUTOSTART.store(!opts.no_autostart, Ordering::SeqCst);
    let _ = layout.ensure_dirs();

    // Single instance: a named mutex held for the process lifetime.
    let mutex_name = to_wide("Local\\PingWAFDesktop");
    // SAFETY: creates or opens a named mutex; the handle is intentionally
    // kept open until process exit.
    let _mutex =
        unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
    let already = std::io::Error::last_os_error().raw_os_error() == Some(183);
    if already {
        message_box(
            std::ptr::null_mut(),
            "PingWAF 控制中心已在运行，请在系统托盘中查看。",
            "PingWAF 控制中心",
        );
        return Ok(());
    }

    if let Ok(body) = serde_json::to_vec_pretty(&serde_json::json!({
        "pid": std::process::id(),
        "config_path": config.display().to_string(),
        "started_at": unix_now(),
    })) {
        let _ = write_atomic(&layout.desktop_instance(), &body);
        DESKTOP_INSTANCE_WRITTEN.store(1, Ordering::SeqCst);
    }

    unsafe { run_ui(opts.minimized, &layout) }
}

unsafe fn run_ui(minimized: bool, layout: &Layout) -> Result<(), String> {
    let hinstance = GetModuleHandleW(std::ptr::null());
    let class_name = to_wide("PingWAFDesktopHost");
    let window_title = to_wide("PingWAF 控制中心");
    let icon = load_icon();

    let wc = WNDCLASSW {
        style: 0x0001 | 0x0002, // CS_VREDRAW | CS_HREDRAW
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: icon,
        hCursor: load_cursor_arrow(),
        hbrBackground: (16 + 1) as *mut core::ffi::c_void, // COLOR_WINDOW + 1
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    // SAFETY: `wc` is fully initialized and the class name outlives the call.
    RegisterClassW(&wc);

    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    // SAFETY: standard CreateWindowExW call with a registered class.
    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        window_title.as_ptr(),
        style,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        600,
        340,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinstance,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return Err("无法创建控制中心窗口".to_string());
    }
    HWND_MAIN.store(hwnd, Ordering::SeqCst);

    // Tray icon.
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = TRAY_ICON.load(Ordering::SeqCst).cast();
    if nid.hIcon.is_null() {
        nid.hIcon = icon;
    }
    write_tip(&mut nid, "PingWAF 控制中心");
    // SAFETY: `nid` is fully initialized for NIM_ADD.
    let added = Shell_NotifyIconW(NIM_ADD, &nid) != 0;
    TRAY_ADDED.store(added, Ordering::SeqCst);

    refresh_status();
    SetTimer(hwnd, 1, 2000, None);

    if !minimized {
        ShowWindow(hwnd, SW_SHOWNORMAL);
        UpdateWindow(hwnd);
    }

    let mut msg: MSG = std::mem::zeroed();
    // SAFETY: standard message pump; GetMessageW returns 0 on WM_QUIT and -1
    // on error.
    loop {
        let result = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
        if result <= 0 {
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    let _ = layout;
    let _ = DESKTOP_INSTANCE_WRITTEN.load(Ordering::SeqCst);
    Ok(())
}

fn load_cursor_arrow() -> *mut core::ffi::c_void {
    // SAFETY: loads the shared arrow cursor (no resources to release).
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::LoadCursorW(
            std::ptr::null_mut(),
            IDC_ARROW,
        )
    }
}

fn write_tip(nid: &mut NOTIFYICONDATAW, text: &str) {
    let wide = to_wide(text);
    nid.szTip = [0u16; 128];
    let len = wide.len().saturating_sub(1).min(127);
    nid.szTip[..len].copy_from_slice(&wide[..len]);
}

fn load_icon() -> *mut core::ffi::c_void {
    let path = exe_dir().join("pingwaf.ico");
    if path.exists() {
        let wide = to_wide(&path.display().to_string());
        // SAFETY: loading an icon from an existing file.
        let handle = unsafe {
            LoadImageW(
                std::ptr::null_mut(),
                wide.as_ptr(),
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE,
            )
        };
        if !handle.is_null() {
            TRAY_ICON.store(handle, Ordering::SeqCst);
            return handle;
        }
    }
    static ICO: &[u8] = include_bytes!("../../packaging/windows/pingwaf.ico");
    if let Some(handle) = icon_from_ico_bytes(ICO) {
        TRAY_ICON.store(handle, Ordering::SeqCst);
        return handle;
    }
    // SAFETY: stock application icon.
    unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) }
}

/// Parses the first image of an `.ico` file into an `HICON` via
/// `CreateIconFromResourceEx`.
fn icon_from_ico_bytes(data: &[u8]) -> Option<*mut core::ffi::c_void> {
    if data.len() < 22 {
        return None;
    }
    let count = u16::from_le_bytes([data[4], data[5]]) as usize;
    if count == 0 || data.len() < 6 + 16 * count {
        return None;
    }
    let entry = &data[6..22];
    let size =
        u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
    let offset =
        u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]])
            as usize;
    if size == 0 || offset.checked_add(size)? > data.len() {
        return None;
    }
    // SAFETY: the slice is within the embedded icon image and the call only
    // reads `size` bytes.
    let handle = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::CreateIconFromResourceEx(
            data[offset..].as_ptr(),
            size as u32,
            1,
            0x0003_0000,
            0,
            0,
            0,
        )
    };
    (!handle.is_null()).then_some(handle)
}

unsafe fn add_control(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
) -> HWND {
    let class_w = to_wide(class);
    let text_w = to_wide(text);
    // SAFETY: creates a child window of `parent` with valid strings.
    let child = unsafe {
        CreateWindowExW(
            0,
            class_w.as_ptr(),
            text_w.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            parent,
            id as *mut core::ffi::c_void,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    if !child.is_null() {
        let font = GetStockObject(DEFAULT_GUI_FONT as i32);
        SendMessageW(child, WM_SETFONT as u32, font as WPARAM, 1);
    }
    child
}

unsafe fn create_controls(hwnd: HWND) {
    let status =
        add_control(hwnd, "STATIC", "● 正在检查状态…", 0, 24, 18, 540, 30, 0);
    HWND_STATUS.store(status, Ordering::SeqCst);
    let info = add_control(hwnd, "STATIC", "", 0, 24, 50, 540, 44, 0);
    HWND_INFO.store(info, Ordering::SeqCst);

    add_control(
        hwnd,
        "BUTTON",
        "打开控制台",
        BS_DEFPUSHBUTTON as u32,
        24,
        112,
        150,
        38,
        ID_OPEN,
    );
    let start = add_control(
        hwnd,
        "BUTTON",
        "启动服务",
        BS_PUSHBUTTON as u32,
        186,
        112,
        120,
        38,
        ID_START,
    );
    let stop = add_control(
        hwnd,
        "BUTTON",
        "停止服务",
        BS_PUSHBUTTON as u32,
        318,
        112,
        120,
        38,
        ID_STOP,
    );
    add_control(
        hwnd,
        "BUTTON",
        "重启服务",
        BS_PUSHBUTTON as u32,
        450,
        112,
        120,
        38,
        ID_RESTART,
    );
    HWND_BTN_START.store(start, Ordering::SeqCst);
    HWND_BTN_STOP.store(stop, Ordering::SeqCst);

    add_control(
        hwnd,
        "BUTTON",
        "运行诊断",
        BS_PUSHBUTTON as u32,
        24,
        164,
        150,
        36,
        ID_DOCTOR,
    );
    add_control(
        hwnd,
        "BUTTON",
        "打开日志目录",
        BS_PUSHBUTTON as u32,
        186,
        164,
        150,
        36,
        ID_LOGS,
    );
    add_control(
        hwnd,
        "BUTTON",
        "打开数据目录",
        BS_PUSHBUTTON as u32,
        348,
        164,
        150,
        36,
        ID_DATA,
    );
    add_control(
        hwnd,
        "STATIC",
        "关闭窗口后仍在系统托盘运行；右键托盘图标可快速启停、诊断或退出。",
        0,
        24,
        224,
        540,
        22,
        0,
    );
    add_control(
        hwnd,
        "STATIC",
        "提示：控制台使用自签证书，浏览器首次访问提示“不安全”时请选择“继续访问”。",
        0,
        24,
        250,
        560,
        22,
        0,
    );
}

fn config_snapshot() -> (String, bool, String) {
    let (admin_addr, tls_enabled, _, _) =
        WinConfig::probe_settings(&config_path());
    let url = format!(
        "{}://{}/",
        if tls_enabled { "https" } else { "http" },
        admin_addr.trim_end_matches('/')
    );
    (admin_addr, tls_enabled, url)
}

struct Snapshot {
    label: String,
    running: bool,
    color: u32,
    detail: String,
}

fn compute_snapshot() -> Snapshot {
    let layout = Layout::from_args(None, Some(&config_path()));
    let (admin_addr, tls_enabled, url) = config_snapshot();
    let service = service_status(SERVICE_NAME);
    let user_state = user_mode_state(&layout);
    let (mut label, running, mut color) = match &service {
        Ok(Some(info)) if info.state == ServiceState::Running => {
            ("服务运行中".to_string(), true, COLOR_OK)
        },
        Ok(Some(info)) => {
            (format!("服务{}", info.state.label()), false, COLOR_WARN)
        },
        Ok(None) => match user_state {
            UserModeState::Running { .. } => {
                ("运行中（用户模式）".to_string(), true, COLOR_OK)
            },
            // The recorded process exists but is more privileged than us:
            // say so instead of claiming it is not running. `running` stays
            // false so the stop button stays disabled; the stop path errors
            // out safely anyway (`user_mode_stop` refuses to kill).
            UserModeState::Unreachable { .. } => (
                "无法确认用户模式进程（权限不足）".to_string(),
                false,
                COLOR_WARN,
            ),
            UserModeState::NotRunning => {
                ("未运行".to_string(), false, COLOR_ERR)
            },
        },
        // The service may well be installed and running; we just lack the
        // rights to ask the service manager. Never claim "not running".
        Err(_) => match user_state {
            UserModeState::Running { .. } => {
                ("运行中（用户模式）".to_string(), true, COLOR_OK)
            },
            UserModeState::Unreachable { .. } => (
                "无法确认用户模式进程（权限不足）".to_string(),
                false,
                COLOR_WARN,
            ),
            UserModeState::NotRunning => (
                "无法查询服务（需要管理员权限）".to_string(),
                false,
                COLOR_WARN,
            ),
        },
    };
    let unreachable = matches!(user_state, UserModeState::Unreachable { .. });
    let healthy = if running {
        probe_health(&admin_addr, tls_enabled, Duration::from_millis(800))
            .map(|probe| probe.healthy())
            .unwrap_or(false)
    } else {
        false
    };
    let mut detail = format!(
        "控制台: {url}\n版本: {}   数据目录: {}",
        version_text(),
        data_dir().display()
    );
    if running {
        if healthy {
            detail.push_str("\n健康检查: 正常");
        } else {
            label.push_str("（健康检查未通过）");
            color = COLOR_WARN;
            detail.push_str("\n健康检查: 未通过，请点击“运行诊断”查看原因");
        }
    } else if unreachable {
        detail.push_str(
            "\n提示: 用户模式进程以更高权限运行，本窗口无法查询或停止它；请以相同权限运行 `pingwaf service status` / `stop`",
        );
    } else {
        detail.push_str(
            "\n提示: 点击“启动服务”，或运行 `pingwaf setup` 完成初始配置",
        );
    }
    Snapshot {
        label,
        running,
        color,
        detail,
    }
}

fn refresh_status() {
    let snapshot = compute_snapshot();
    let status_hwnd = HWND_STATUS.load(Ordering::SeqCst);
    let info_hwnd = HWND_INFO.load(Ordering::SeqCst);
    STATUS_COLOR.store(snapshot.color, Ordering::SeqCst);
    // SAFETY: handles are window handles created on the UI thread.
    unsafe {
        if !status_hwnd.is_null() {
            let text = to_wide(&format!("● {}", snapshot.label));
            SetWindowTextW(status_hwnd, text.as_ptr());
        }
        if !info_hwnd.is_null() {
            let text = to_wide(&snapshot.detail);
            SetWindowTextW(info_hwnd, text.as_ptr());
        }
        let start = HWND_BTN_START.load(Ordering::SeqCst);
        let stop = HWND_BTN_STOP.load(Ordering::SeqCst);
        let busy = BUSY.load(Ordering::SeqCst);
        if !start.is_null() {
            EnableWindow(start, i32::from(!busy && !snapshot.running));
        }
        if !stop.is_null() {
            EnableWindow(stop, i32::from(!busy && snapshot.running));
        }
    }
    if let Ok(mut guard) = SNAPSHOT.lock() {
        guard.label = snapshot.label.clone();
        guard.running = snapshot.running;
    }
    if TRAY_ADDED.load(Ordering::SeqCst) {
        let hwnd = HWND_MAIN.load(Ordering::SeqCst);
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_TIP;
        write_tip(&mut nid, &format!("PingWAF 控制中心 - {}", snapshot.label));
        // SAFETY: update the tooltip of the icon added in run_ui.
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

fn message_box(hwnd: HWND, text: &str, caption: &str) {
    let text_w = to_wide(text);
    let caption_w = to_wide(caption);
    // SAFETY: valid strings; modal message box owned by `hwnd` or desktop.
    unsafe {
        MessageBoxW(
            hwnd,
            text_w.as_ptr(),
            caption_w.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn autostart_enabled() -> bool {
    run_hidden(
        "reg",
        &[
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "PingWAF Desktop",
        ],
    )
    .is_some_and(|out| out.status.success())
}

fn toggle_autostart() {
    let enable = !autostart_enabled();
    let result = if enable {
        let exe = exe_path();
        let value = format!("\"{}\" desktop --minimized", exe.display());
        run_hidden(
            "reg",
            &[
                "add",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "PingWAF Desktop",
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ],
        )
    } else {
        run_hidden(
            "reg",
            &[
                "delete",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "PingWAF Desktop",
                "/f",
            ],
        )
    };
    let ok = result.is_some_and(|out| out.status.success());
    if !ok {
        message_box(
            HWND_MAIN.load(Ordering::SeqCst),
            if enable {
                "无法写入开机自启动项，请检查注册表权限。"
            } else {
                "无法移除开机自启动项，请检查注册表权限。"
            },
            "PingWAF 控制中心",
        );
    }
}

fn run_service_command(sub: &str) -> Result<String, String> {
    let exe = exe_path();
    let cfg = config_path();
    let exe_s = exe.display().to_string();
    let cfg_s = cfg.display().to_string();
    let output = run_hidden(
        &exe_s,
        &["service", sub, "--config", &cfg_s, "--timeout", "20"],
    )
    .ok_or_else(|| "无法启动 pingwaf 子进程".to_string())?;
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        Ok(text.trim().to_string())
    } else if text.trim().is_empty() {
        Err(format!(
            "命令 `service {sub}` 失败（退出码 {:?}）",
            output.status.code()
        ))
    } else {
        Err(text.trim().to_string())
    }
}

/// Result of a background tray command, handed back to the UI thread via
/// `WM_CMD_DONE` (pointer carried in `lparam`).
struct CommandOutcome {
    fail_title: &'static str,
    ok_title: Option<&'static str>,
    result: Result<Option<String>, String>,
}

fn start_task() -> Result<Option<String>, String> {
    run_service_command("start").map(|_| None)
}

fn stop_task() -> Result<Option<String>, String> {
    run_service_command("stop")
        .and_then(|_| {
            // Also stop a user-mode process when no service is installed.
            let layout = Layout::from_args(None, Some(&config_path()));
            crate::win::service::user_mode_stop(&layout)
        })
        .map(|_| None)
}

fn restart_task() -> Result<Option<String>, String> {
    run_service_command("restart").map(|_| None)
}

fn doctor_task() -> Result<Option<String>, String> {
    let exe = exe_path().display().to_string();
    let cfg = config_path().display().to_string();
    let output = run_hidden(&exe, &["doctor", "--config", &cfg]);
    let text = match output {
        Some(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).to_string();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            if text.trim().is_empty() {
                "诊断未返回结果。".to_string()
            } else {
                text
            }
        },
        None => "无法运行诊断命令。".to_string(),
    };
    Ok(Some(text))
}

fn finish_outcome(hwnd: HWND, outcome: CommandOutcome) {
    BUSY.store(false, Ordering::SeqCst);
    refresh_status();
    match outcome.result {
        Ok(Some(text)) => {
            message_box(
                hwnd,
                text.trim(),
                outcome.ok_title.unwrap_or("PingWAF"),
            );
        },
        Ok(None) => {},
        Err(err) => message_box(hwnd, &err, outcome.fail_title),
    }
}

/// Runs a slow tray action (service start/stop/restart, diagnose) on a
/// worker thread so the message loop and tray stay responsive, then posts
/// `WM_CMD_DONE` back to the UI thread. Re-entrant clicks are ignored while
/// a command is in flight.
fn spawn_command(
    hwnd: HWND,
    fail_title: &'static str,
    ok_title: Option<&'static str>,
    task: fn() -> Result<Option<String>, String>,
) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let start = HWND_BTN_START.load(Ordering::SeqCst);
    let stop = HWND_BTN_STOP.load(Ordering::SeqCst);
    // SAFETY: these are our own button handles created on the UI thread.
    unsafe {
        if !start.is_null() {
            EnableWindow(start, 0);
        }
        if !stop.is_null() {
            EnableWindow(stop, 0);
        }
    }
    let hwnd_value = hwnd as isize;
    let spawned = std::thread::Builder::new()
        .name("pingwaf-tray-command".to_string())
        .spawn(move || {
            // Reset BUSY on every exit path that never reaches the UI
            // thread (panic, failed PostMessageW); otherwise the tray
            // buttons stay disabled forever.
            let mut busy_guard = BusyGuard { armed: true };
            // A panicking task must not leave the tray permanently locked:
            // convert it into a normal error outcome.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                task,
            ))
            .unwrap_or_else(|_| {
                Err(
                    "后台任务异常终止（内部错误），操作未完成；请查看日志或重新运行 `pingwaf doctor`"
                        .to_string(),
                )
            });
            let outcome = CommandOutcome {
                fail_title,
                ok_title,
                result,
            };
            let raw = Box::into_raw(Box::new(outcome));
            // SAFETY: `raw` points to a valid Box allocation that stays
            // alive until the UI thread reclaims it in `WM_CMD_DONE` (or,
            // if the window is already gone, right below).
            let posted = unsafe {
                PostMessageW(hwnd_value as HWND, WM_CMD_DONE, 0, raw as LPARAM)
            };
            if posted == 0 {
                // SAFETY: message was not delivered, so ownership never
                // left this thread; drop the allocation to avoid a leak.
                unsafe {
                    drop(Box::from_raw(raw));
                }
                // The UI thread will never call `finish_outcome`, so the
                // guard releases BUSY here (`WM_TIMER` re-enables buttons).
                return;
            }
            busy_guard.armed = false;
        });
    if spawned.is_err() {
        // No worker thread available: fall back to running inline so the
        // action is not silently lost.
        BUSY.store(false, Ordering::SeqCst);
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
                .unwrap_or_else(|_| {
                    Err("后台任务异常终止（内部错误），操作未完成。"
                        .to_string())
                });
        let outcome = CommandOutcome {
            fail_title,
            ok_title,
            result,
        };
        finish_outcome(hwnd, outcome);
    }
}

/// Releases `BUSY` unless the outcome was handed over to the UI thread.
struct BusyGuard {
    armed: bool,
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        if self.armed {
            BUSY.store(false, Ordering::SeqCst);
        }
    }
}

fn handle_command(id: usize) {
    let hwnd = HWND_MAIN.load(Ordering::SeqCst);
    match id {
        ID_OPEN => {
            let (_, _, url) = config_snapshot();
            if let Err(err) = open_target(&url) {
                message_box(hwnd, &err, "PingWAF 控制中心");
            }
        },
        ID_START => spawn_command(hwnd, "启动服务失败", None, start_task),
        ID_STOP => spawn_command(hwnd, "停止服务失败", None, stop_task),
        ID_RESTART => spawn_command(hwnd, "重启服务失败", None, restart_task),
        ID_DOCTOR => spawn_command(
            hwnd,
            "PingWAF 诊断结果",
            Some("PingWAF 诊断结果"),
            doctor_task,
        ),
        ID_LOGS => {
            let layout = Layout::from_args(None, Some(&config_path()));
            let _ = layout.ensure_dirs();
            let _ = open_target(&layout.logs_dir().display().to_string());
        },
        ID_DATA => {
            let layout = Layout::from_args(None, Some(&config_path()));
            let _ = layout.ensure_dirs();
            let _ = open_target(&layout.data_dir.display().to_string());
        },
        ID_AUTOSTART => toggle_autostart(),
        ID_ABOUT => {
            let text = format!(
                "PingWAF 控制中心\n\n版本: {}\n服务名: {}\n配置: {}\n数据目录: {}\n\nPingWAF — Web 应用防火墙（控制面 + 数据面一体化）",
                version_text(),
                SERVICE_NAME,
                config_path().display(),
                data_dir().display()
            );
            message_box(hwnd, &text, "关于 PingWAF");
        },
        ID_EXIT => {
            // SAFETY: destroys the main window, ending the message loop.
            unsafe {
                DestroyWindow(hwnd);
            }
        },
        _ => {},
    }
}

fn show_main_window() {
    let hwnd = HWND_MAIN.load(Ordering::SeqCst);
    if hwnd.is_null() {
        return;
    }
    // SAFETY: standard show/foreground calls on our own window.
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        refresh_status();
    }
}

fn show_tray_menu() {
    let hwnd = HWND_MAIN.load(Ordering::SeqCst);
    if hwnd.is_null() {
        return;
    }
    refresh_status();
    let running = SNAPSHOT.lock().map(|s| s.running).unwrap_or(false);
    // SAFETY: builds a temporary popup menu, tracks it, then destroys it.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let item = |label: &str, id: usize, flags: u32| {
            let wide = to_wide(label);
            AppendMenuW(menu, MF_STRING | flags, id, wide.as_ptr());
        };
        item("打开控制中心", ID_OPEN + 1000, 0);
        item("打开控制台", ID_OPEN, 0);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        if running {
            item("停止服务", ID_STOP, 0);
        } else {
            item("启动服务", ID_START, 0);
        }
        item("重启服务", ID_RESTART, 0);
        item("运行诊断", ID_DOCTOR, 0);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        item("打开数据目录", ID_DATA, 0);
        item("打开日志目录", ID_LOGS, 0);
        if SHOW_AUTOSTART.load(Ordering::SeqCst) {
            item(
                "开机自启动",
                ID_AUTOSTART,
                if autostart_enabled() { MF_CHECKED } else { 0 },
            );
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        item("关于 PingWAF", ID_ABOUT, 0);
        item("退出", ID_EXIT, 0);

        let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, 0, 0, 0);
        DestroyMenu(menu);
        if chosen != 0 {
            let id = chosen as usize;
            if id == ID_OPEN + 1000 {
                show_main_window();
            } else {
                handle_command(id);
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            unsafe { create_controls(hwnd) };
            0
        },
        WM_TIMER => {
            refresh_status();
            0
        },
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            if id >= ID_OPEN && id <= ID_EXIT {
                handle_command(id);
            }
            0
        },
        WM_CMD_DONE => {
            let ptr = lparam as *mut CommandOutcome;
            if !ptr.is_null() {
                // SAFETY: `ptr` was produced by Box::into_raw in
                // spawn_command and posted here exactly once; taking it back
                // restores ownership on the UI thread.
                let outcome = unsafe { *Box::from_raw(ptr) };
                finish_outcome(hwnd, outcome);
            }
            0
        },
        WM_TRAY => {
            let event = (lparam & 0xFFFF) as u32;
            // WM_LBUTTONUP (514), WM_LBUTTONDBLCLK (515), WM_RBUTTONUP (517)
            if event == 514 || event == 515 {
                show_main_window();
            } else if event == 517 {
                show_tray_menu();
            }
            0
        },
        WM_KEYDOWN => {
            if wparam == 0x1B {
                // VK_ESCAPE: hide to tray
                ShowWindow(hwnd, SW_HIDE);
                return 0;
            }
            if wparam == 0x0D {
                // VK_RETURN: default action = open console
                handle_command(ID_OPEN);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        },
        WM_CLOSE => {
            // Closing the window keeps the app in the notification area.
            ShowWindow(hwnd, SW_HIDE);
            0
        },
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            let target = lparam as HWND;
            if target == HWND_STATUS.load(Ordering::SeqCst) {
                SetTextColor(hdc, STATUS_COLOR.load(Ordering::SeqCst));
                SetBkMode(hdc, TRANSPARENT as i32);
            }
            GetStockObject(NULL_BRUSH as i32) as LRESULT
        },
        WM_DESTROY => {
            if TRAY_ADDED.swap(false, Ordering::SeqCst) {
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = 1;
                Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            KillTimer(hwnd, 1);
            let icon = TRAY_ICON.load(Ordering::SeqCst);
            if !icon.is_null() {
                DestroyIcon(icon.cast());
            }
            if DESKTOP_INSTANCE_WRITTEN.swap(0, Ordering::SeqCst) == 1 {
                let _ = std::fs::remove_file(
                    Layout::from_args(None, Some(&config_path()))
                        .desktop_instance(),
                );
            }
            PostQuitMessage(0);
            0
        },
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_header_is_consistent() {
        static ICO: &[u8] =
            include_bytes!("../../packaging/windows/pingwaf.ico");
        assert!(ICO.len() > 22);
        let count = u16::from_le_bytes([ICO[4], ICO[5]]);
        assert!(count >= 1);
        // The first directory entry points inside the file.
        let entry = &ICO[6..22];
        let size =
            u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]])
                as usize;
        let offset =
            u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]])
                as usize;
        assert!(size > 0);
        assert!(offset + size <= ICO.len());
    }

    #[test]
    fn list_controls_ids_are_stable() {
        assert_eq!(ID_OPEN + 1000, 1101);
        assert!(ID_EXIT > ID_ABOUT);
    }
}
