//! Windows desktop integration: first-run wizard, service lifecycle, doctor,
//! tray control center and the restart helper.
//!
//! The portable pieces (paths, TOML rendering, redaction, HTTP health probe,
//! database check) are compiled and unit-tested on every platform; the Win32
//! glue is gated to Windows. On other platforms the commands answer with a
//! clear Chinese message and exit code 1 instead of pretending to work.
//!
//! On non-Windows builds most of the portable helpers are only reached from
//! the tests or from the Windows-gated modules, so dead-code warnings are
//! silenced there (the Windows build still checks them).
#![cfg_attr(not(windows), allow(dead_code))]

pub mod config;
pub mod db;
pub mod net;
pub mod paths;
pub mod util;

#[cfg(windows)]
pub mod acl;
#[cfg(windows)]
pub mod desktop;
#[cfg(windows)]
pub mod doctor;
#[cfg(windows)]
pub mod service;
#[cfg(windows)]
pub mod setup;

use crate::cli::PingWafCommand;

/// Dispatches the Windows subcommands. Called from `admin::run` before any
/// database work.
#[cfg(windows)]
pub async fn run_command(command: PingWafCommand) -> anyhow::Result<()> {
    match command {
        PingWafCommand::Setup(opts) => {
            setup::run(&opts).await.map_err(anyhow::Error::msg)
        },
        PingWafCommand::Service { command } => {
            run_service(command).map_err(anyhow::Error::msg)
        },
        PingWafCommand::Doctor(opts) => {
            let code = doctor::run(&opts).await;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        },
        PingWafCommand::Desktop(opts) => {
            desktop::run(&opts).map_err(anyhow::Error::msg)
        },
        PingWafCommand::RestartHelper(opts) => {
            run_restart_helper(opts.wait_pid, &opts.log, &opts.args)
                .map_err(anyhow::Error::msg)
        },
        _ => Err(anyhow::anyhow!("不是 Windows 集成子命令")),
    }
}

/// Runs the `pingwaf service ...` subcommands.
#[cfg(windows)]
fn run_service(command: crate::cli::ServiceCommand) -> Result<(), String> {
    use crate::cli::ServiceCommand;
    use crate::win::config::WinConfig;
    use crate::win::paths::{Layout, SERVICE_NAME};
    use crate::win::service::{
        describe_status, firewall_remove_all, run_host, service_install,
        service_restart, service_start, service_status, service_stop,
        service_uninstall, status_json, user_mode_start, user_mode_stop,
    };
    use std::time::Duration;

    match command {
        ServiceCommand::Install(opts) => {
            let layout = Layout::from_args(None, opts.config.as_deref());
            let config =
                opts.config.clone().unwrap_or_else(|| layout.config_path());
            let message = service_install(
                &opts.name,
                &config,
                opts.display_name.as_deref(),
                opts.description.as_deref(),
                opts.demand,
                !opts.no_recovery,
            )?;
            println!("{message}");
            println!("配置文件: {}", config.display());
            println!(
                "提示: 运行 `pingwaf service start` 或 `pingwaf setup` 启动服务。"
            );
            Ok(())
        },
        ServiceCommand::Uninstall {
            name,
            remove_firewall,
        } => {
            let removed = service_uninstall(&name, remove_firewall)?;
            if removed {
                println!("Windows 服务 {name} 已停止并删除。");
            } else {
                println!("未发现已安装的 Windows 服务 {name}，无需卸载。");
            }
            if remove_firewall {
                match firewall_remove_all() {
                    Ok(names) if !names.is_empty() => {
                        println!("已移除防火墙规则: {}", names.join("、"));
                    },
                    Ok(_) => println!("未发现 PingWAF 防火墙规则。"),
                    Err(err) => eprintln!("[!] 清理防火墙规则未完成: {err}"),
                }
            }
            let layout = Layout::new(None);
            if layout.user_mode_json().exists() {
                match user_mode_stop(&layout) {
                    Ok(()) => println!("已停止用户模式进程。"),
                    Err(err) => eprintln!("[!] 未能停止用户模式进程: {err}"),
                }
            }
            println!(
                "数据目录 {} 已保留（含配置/日志/缓存）；如需彻底清理请手工删除或使用 install.ps1 -Uninstall -PurgeData。",
                layout.data_dir.display()
            );
            Ok(())
        },
        ServiceCommand::Start(opts) => {
            // Distinguish "no service installed" (fall back to user mode)
            // from "service state cannot be queried" (never start a second,
            // user-mode instance next to an installed service).
            let service = service_status(&opts.name).map_err(|err| {
                format!(
                    "无法查询 Windows 服务 {}: {err}\n为避免重复启动，请以可查询该服务的账户（通常为管理员）运行。",
                    opts.name
                )
            })?;
            if service.is_some() {
                service_start(&opts.name, Duration::from_secs(opts.timeout))?;
                println!("Windows 服务 {} 已启动。", opts.name);
                return Ok(());
            }
            // User-mode fallback.
            let layout = Layout::from_args(None, opts.config.as_deref());
            let config =
                opts.config.clone().unwrap_or_else(|| layout.config_path());
            let cfg = WinConfig::load(&config)?;
            let pid = user_mode_start(&layout, &config, &cfg.admin_addr)?;
            wait_healthy(&cfg, Duration::from_secs(opts.timeout))?;
            println!(
                "未安装 Windows 服务，已以用户模式启动（PID {pid}）。\n控制台: {}",
                cfg.console_url()
            );
            Ok(())
        },
        ServiceCommand::Stop(opts) => {
            let mut stopped_any = false;
            let service = service_status(&opts.name).map_err(|err| {
                format!(
                    "无法查询 Windows 服务 {}: {err}\n请以可查询该服务的账户（通常为管理员）运行。",
                    opts.name
                )
            })?;
            if service.is_some() {
                service_stop(&opts.name, Duration::from_secs(opts.timeout))?;
                println!("Windows 服务 {} 已停止。", opts.name);
                stopped_any = true;
            }
            let layout = Layout::from_args(None, opts.config.as_deref());
            if layout.user_mode_json().exists() {
                let had_pid =
                    crate::win::service::user_mode_pid(&layout).is_some();
                // A stale record (process exited or PID reused) is only
                // discarded; an unreachable process returns an error and
                // keeps the record instead of claiming it stopped.
                user_mode_stop(&layout)?;
                if had_pid {
                    println!("用户模式进程已停止。");
                    stopped_any = true;
                }
            }
            if !stopped_any {
                println!("PingWAF 当前未运行。");
            }
            Ok(())
        },
        ServiceCommand::Restart(opts) => {
            let service = service_status(&opts.name).map_err(|err| {
                format!(
                    "无法查询 Windows 服务 {}: {err}\n为避免重复启动，请以可查询该服务的账户（通常为管理员）运行。",
                    opts.name
                )
            })?;
            if service.is_some() {
                service_restart(&opts.name, Duration::from_secs(opts.timeout))?;
                println!("Windows 服务 {} 已重启。", opts.name);
                return Ok(());
            }
            let layout = Layout::from_args(None, opts.config.as_deref());
            let config =
                opts.config.clone().unwrap_or_else(|| layout.config_path());
            let cfg = WinConfig::load(&config)?;
            user_mode_stop(&layout)?;
            let pid = user_mode_start(&layout, &config, &cfg.admin_addr)?;
            wait_healthy(&cfg, Duration::from_secs(opts.timeout))?;
            println!("用户模式进程已重启（PID {pid}）。");
            Ok(())
        },
        ServiceCommand::Status { name, config, json } => {
            let layout = Layout::from_args(None, config.as_deref());
            let config_path = config.unwrap_or_else(|| layout.config_path());
            let (admin_addr, tls_enabled, _, _) =
                WinConfig::probe_settings(&config_path);
            let service = service_status(&name);
            let service_arg = match &service {
                Ok(found) => Ok(found.as_ref()),
                Err(err) => Err(err.as_str()),
            };
            let value = status_json(
                service_arg,
                &layout,
                &admin_addr,
                tls_enabled,
                Duration::from_secs(2),
            );
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value)
                        .map_err(|e| format!("无法输出状态: {e}"))?
                );
            } else {
                let describe = describe_status(&value);
                println!("状态    : {describe}");
                if let Some(err) = value["service_error"].as_str() {
                    println!(
                        "服务查询: 失败（{err}）；无法确认是否已安装 Windows 服务，请以管理员身份运行后重试"
                    );
                }
                println!(
                    "模式    : {}",
                    match value["mode"].as_str().unwrap_or("") {
                        "service" => "Windows 服务",
                        "user" => "用户模式",
                        _ => "未知（Windows 服务查询失败）",
                    }
                );
                if let Some(pid) = value["pid"].as_u64() {
                    println!("进程 PID: {pid}");
                }
                println!("控制台  : {admin_addr}");
                println!(
                    "健康检查: {}",
                    if value["healthy"].as_bool().unwrap_or(false) {
                        "正常"
                    } else {
                        "未通过"
                    }
                );
            }
            Ok(())
        },
        ServiceCommand::Host(opts) => {
            let layout = Layout::from_args(None, opts.config.as_deref());
            let config =
                opts.config.clone().unwrap_or_else(|| layout.config_path());
            let name = if opts.name.is_empty() {
                SERVICE_NAME.to_string()
            } else {
                opts.name.clone()
            };
            run_host(&name, &config, opts.console)?;
            Ok(())
        },
    }
}

#[cfg(windows)]
fn wait_healthy(
    cfg: &crate::win::config::WinConfig,
    timeout: std::time::Duration,
) -> Result<(), String> {
    use crate::win::net::probe_health;
    let deadline = std::time::Instant::now() + timeout;
    let mut last;
    loop {
        match probe_health(
            &cfg.admin_addr,
            cfg.tls_enabled,
            std::time::Duration::from_secs(2),
        ) {
            Ok(probe) if probe.healthy() => return Ok(()),
            Ok(probe) => {
                last = format!(
                    "status={:?} database={:?} HTTP {}",
                    probe.status, probe.database, probe.status_code
                );
            },
            Err(err) => last = err,
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "等待 PingWAF 就绪超时（{} 秒）: {last}",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Hidden `__restart-helper`: waits for the old process to exit, then starts
/// the replacement with the original arguments, detached, logging to `log`.
#[cfg(windows)]
fn run_restart_helper(
    wait_pid: u32,
    log: &std::path::Path,
    args: &[String],
) -> Result<(), String> {
    use std::fs::OpenOptions;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject,
    };
    const SYNCHRONIZE: u32 = 0x0010_0000;

    if wait_pid != 0 {
        // SAFETY: SYNCHRONIZE-only handle used solely for waiting; closed
        // immediately afterwards.
        unsafe {
            let handle = OpenProcess(SYNCHRONIZE, 0, wait_pid);
            if !handle.is_null() {
                WaitForSingleObject(
                    handle,
                    Duration::from_secs(120).as_millis() as u32,
                );
                CloseHandle(handle);
            }
        }
    }
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = OpenOptions::new().create(true).append(true).open(log);
    let exe = paths::exe_path();
    let os_args: Vec<std::ffi::OsString> =
        args.iter().map(std::ffi::OsString::from).collect();
    let child =
        crate::win::util::spawn_detached(&exe, &os_args, &[], None, Some(log))
            .map_err(|e| format!("无法启动新进程 {}: {e}", exe.display()))?;
    let child_pid = child.id();
    drop(child);
    // In user mode the replacement inherits the same data directory: refresh
    // `run\user-mode.json` so `service status/stop/restart` keep tracking the
    // live process after a self-restart (e.g. a listener change apply).
    if let Some(data_dir) =
        std::env::var_os("PINGWAF_DATA_DIR").filter(|value| !value.is_empty())
    {
        let layout = paths::Layout::from_args(
            Some(std::path::Path::new(&data_dir)),
            None,
        );
        if let Some(mut info) = crate::win::service::read_user_mode(&layout)
            && info.pid == wait_pid
        {
            info.pid = child_pid;
            info.started_at = paths::unix_now();
            if let Ok(body) = serde_json::to_vec_pretty(&info) {
                let _ = crate::win::config::write_atomic(
                    &layout.user_mode_json(),
                    &body,
                );
            }
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log) {
        use std::io::Write;
        let _ = writeln!(
            f,
            "{} [restart-helper] 新进程已启动 pid={}",
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ"),
            child_pid
        );
    }
    Ok(())
}

/// Non-Windows platforms answer the Windows-only subcommands with a clear
/// message and exit code 1.
#[cfg(not(windows))]
pub async fn run_command(command: PingWafCommand) -> anyhow::Result<()> {
    let name = match &command {
        PingWafCommand::Setup(_) => "setup",
        PingWafCommand::Service { .. } => "service",
        PingWafCommand::Doctor(_) => "doctor",
        PingWafCommand::Desktop(_) => "desktop",
        PingWafCommand::RestartHelper(_) => "__restart-helper",
        _ => "command",
    };
    anyhow::bail!(
        "`pingwaf {name}` 仅支持 Windows。Linux 请使用 `pingwaf all-in-one` 配合 systemd（见 docs/deployment.md）"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_layout_roundtrip_is_available_on_all_platforms() {
        let layout =
            paths::Layout::new(Some(std::path::Path::new("test-data")));
        assert!(layout.config_path().ends_with("pingwaf.toml"));
        assert!(layout.log_service().ends_with("pingwaf-service.log"));
    }

    #[test]
    fn unknown_command_is_rejected_politely() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        #[cfg(not(windows))]
        {
            let result = rt.block_on(run_command(PingWafCommand::Desktop(
                crate::cli::DesktopOpts {
                    config: None,
                    minimized: false,
                    no_autostart: false,
                },
            )));
            let err = result.expect_err("linux stub must fail");
            assert!(err.to_string().contains("仅支持 Windows"));
        }
    }
}
