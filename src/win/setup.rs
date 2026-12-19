//! `pingwaf setup`: the Windows first-run wizard.
//!
//! Checks/creates the database, writes `pingwaf.toml` + `install.json`,
//! installs/starts the Windows service (or a detached user-mode process when
//! not elevated / `--no-service`), waits for `/healthz` and prints a summary.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::cli::SetupOpts;
use crate::win::config::{
    WinConfig, generate_jwt_secret, generate_password, write_atomic,
};
use crate::win::db::{EnsureOutcome, ensure_database};
use crate::win::net::{probe_health, split_host_port};
use crate::win::paths::{
    InstallInfo, Layout, SERVICE_NAME, exe_path, rfc3339_now,
};
use crate::win::service::{
    ServiceState, firewall_add, parse_ports, service_install, service_start,
    service_status, user_mode_start,
};
use crate::win::util::{can_manage_services, open_target};

const HEALTH_TIMEOUT: Duration = Duration::from_secs(30);
const DB_TIMEOUT: Duration = Duration::from_secs(15);

struct Answers {
    db_url: String,
    admin_addr: String,
    grpc_addr: String,
    admin_email: String,
    admin_password: Option<String>,
    firewall: Option<String>,
}

/// Runs the wizard. The caller prints the returned error to stderr.
pub async fn run(opts: &SetupOpts) -> Result<(), String> {
    let layout =
        Layout::from_args(opts.data_dir.as_deref(), opts.config.as_deref());
    let config_path =
        opts.config.clone().unwrap_or_else(|| layout.config_path());
    layout.ensure_dirs().map_err(|e| {
        format!(
            "无法创建数据目录 {}: {e}\n建议: 以管理员身份运行，或通过 --data-dir 指定可写目录",
            layout.data_dir.display()
        )
    })?;
    // Protect the whole data tree before any secret is written: freshly
    // created directories otherwise inherit `Users` access from
    // `%ProgramData%`. Tightening a directory with inheritable entries also
    // covers every file later created inside it.
    let dir_entries =
        acl_dir_grant_entries(&std::env::var("USERNAME").unwrap_or_default());
    for dir in [
        layout.data_dir.clone(),
        layout.config_dir(),
        layout.logs_dir(),
        layout.run_dir(),
        layout.data_subdir(),
        layout.cache_dir(),
        layout.backups_dir(),
    ] {
        tighten_acl(&dir, &dir_entries);
    }

    let existing = if config_path.exists() && !opts.force {
        WinConfig::load(&config_path).ok()
    } else {
        None
    };

    let answers = if opts.yes {
        Answers {
            db_url: opts.db_url.clone(),
            admin_addr: opts.admin_addr.clone(),
            grpc_addr: opts.grpc_addr.clone(),
            admin_email: opts.admin_email.clone(),
            admin_password: opts.admin_password.clone(),
            firewall: opts.firewall.clone(),
        }
    } else {
        prompt_answers(opts, &layout, existing.as_ref())?
    };

    let (jwt_secret, jwt_generated) = match (&opts.jwt_secret, &existing) {
        (Some(secret), _) if !secret.trim().is_empty() => {
            (secret.clone(), false)
        },
        (_, Some(prev)) if !opts.force && prev.jwt_secret.len() >= 16 => {
            (prev.jwt_secret.clone(), false)
        },
        _ => (generate_jwt_secret(), true),
    };
    let (admin_password, password_generated) = match &answers.admin_password {
        Some(pwd) if !pwd.trim().is_empty() => (pwd.clone(), false),
        _ => match &existing {
            Some(prev) if !opts.force && prev.admin_password.len() >= 8 => {
                (prev.admin_password.clone(), false)
            },
            _ => (generate_password(), true),
        },
    };
    if admin_password.len() < 8 {
        return Err("管理员密码至少需要 8 个字符".to_string());
    }
    if jwt_secret.len() < 16 {
        return Err("JWT 密钥至少需要 16 个字符".to_string());
    }

    let tls_sans: Vec<String> = opts
        .tls_sans
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let cfg = WinConfig {
        db_url: answers.db_url.clone(),
        admin_addr: answers.admin_addr.clone(),
        grpc_addr: answers.grpc_addr.clone(),
        jwt_secret,
        admin_email: answers.admin_email.clone(),
        admin_password,
        tls_enabled: existing.as_ref().map(|c| c.tls_enabled).unwrap_or(true),
        tls_sans: if tls_sans.is_empty() {
            vec!["127.0.0.1".to_string(), "localhost".to_string()]
        } else {
            tls_sans
        },
        serve_frontend: true,
        cache_dir: layout.cache_dir().display().to_string(),
    };

    // 1. Database: connect, create the database when it is missing.
    let db_note = match ensure_database(&cfg.db_url, DB_TIMEOUT).await {
        Ok(EnsureOutcome::AlreadyExists) => {
            "已连接（数据库已存在）".to_string()
        },
        Ok(EnsureOutcome::Created) => "已连接（已自动创建数据库）".to_string(),
        Err(err) => {
            eprintln!("[✗] 数据库检查失败");
            return Err(format!(
                "{err}\n\n修复后重新运行: pingwaf setup --yes{}",
                if opts.no_service { " --no-service" } else { "" }
            ));
        },
    };

    // 2. Configuration + install metadata.
    write_atomic(&config_path, cfg.render_toml().as_bytes()).map_err(|e| {
        format!("无法写入配置文件 {}: {e}", config_path.display())
    })?;
    tighten_acl(
        &config_path,
        &acl_grant_entries(&std::env::var("USERNAME").unwrap_or_default()),
    );
    let admin_port = split_host_port(&cfg.admin_addr)
        .map(|(_, port)| port)
        .unwrap_or(9080);
    let install = InstallInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        service_name: SERVICE_NAME.to_string(),
        config_path: config_path.display().to_string(),
        admin_addr: cfg.admin_addr.clone(),
        installed_at: rfc3339_now(),
    };
    let install_body = serde_json::to_vec_pretty(&install)
        .map_err(|e| format!("无法序列化安装信息: {e}"))?;
    write_atomic(&layout.install_json(), &install_body)
        .map_err(|e| format!("无法写入安装信息: {e}"))?;

    // 3. Start mode.
    let want_service = if opts.no_service {
        false
    } else if opts.service {
        true
    } else {
        can_manage_services()
    };
    let mode = if want_service { "service" } else { "user" };

    if want_service {
        let outcome = service_install(
            SERVICE_NAME,
            &config_path,
            None,
            None,
            false,
            true,
        )
        .map_err(|e| {
            format!(
                "{e}\n可改用用户模式（无需管理员）: pingwaf setup --yes --no-service"
            )
        })?;
        if !opts.no_start {
            // A running service keeps the old binary/config until restarted.
            let running = service_status(SERVICE_NAME)
                .ok()
                .flatten()
                .is_some_and(|info| info.state == ServiceState::Running);
            if running {
                let _ = crate::win::service::service_restart(
                    SERVICE_NAME,
                    Duration::from_secs(30),
                );
            }
            service_start(SERVICE_NAME, Duration::from_secs(30))
                .map_err(|e| format!("{e}\n{}", outcome))?;
        }
    } else if !opts.no_start {
        user_mode_start(&layout, &config_path, &cfg.admin_addr).map_err(
            |e| format!("{e}\n日志: {}", layout.log_user().display()),
        )?;
    }

    // 4. Wait for the control plane to become healthy.
    let service_state = if want_service {
        service_status(SERVICE_NAME)
            .ok()
            .flatten()
            .map(|info| service_status_label(&info.state))
            .unwrap_or_else(|| "未知".to_string())
    } else if opts.no_start {
        "未启动".to_string()
    } else {
        "运行中（用户模式）".to_string()
    };

    if !opts.no_start {
        match wait_healthy(&cfg, HEALTH_TIMEOUT).await {
            Ok(()) => {},
            Err(err) => {
                let log = if want_service {
                    layout.log_service()
                } else {
                    layout.log_user()
                };
                return Err(format!(
                    "{err}\n日志: {}\n诊断: pingwaf doctor\n服务日志可能包含具体原因（如端口被占用）",
                    log.display()
                ));
            },
        }
    }

    // 5. Optional firewall rules.
    let mut firewall_note: Option<String> = None;
    let firewall_ports = match &answers.firewall {
        Some(raw) if !raw.trim().is_empty() => match parse_ports(raw) {
            Ok(ports) => {
                if want_service || can_manage_services() {
                    match firewall_add(&ports, admin_port, &exe_path()) {
                        Ok(names) => {
                            firewall_note = Some(format!(
                                "已添加 {} 条防火墙规则: {}",
                                names.len(),
                                names.join("、")
                            ));
                        },
                        Err(err) => {
                            firewall_note =
                                Some(format!("防火墙规则未添加: {err}"));
                        },
                    }
                } else {
                    firewall_note = Some(
                        "防火墙规则需要管理员权限；本次已跳过（局域网访问需管理员执行或手工放行端口）"
                            .to_string(),
                    );
                }
                Some(ports)
            },
            Err(err) => {
                firewall_note = Some(format!("防火墙端口无效: {err}"));
                None
            },
        },
        _ => None,
    };
    let _ = firewall_ports;

    // 6. Summary.
    if opts.json {
        let mut summary = serde_json::json!({
            "console_url": cfg.console_url(),
            "admin_email": cfg.admin_email,
            "config_path": config_path.display().to_string(),
            "data_dir": layout.data_dir.display().to_string(),
            "mode": mode,
            "service_state": service_state,
            "database": "up",
            "db_note": db_note,
            "password_generated": password_generated,
            "firewall": firewall_note,
        });
        if password_generated {
            summary["admin_password"] =
                serde_json::Value::String(cfg.admin_password.clone());
        }
        if jwt_generated {
            summary["jwt_secret_generated"] = serde_json::Value::Bool(true);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&summary)
                .map_err(|e| format!("无法输出摘要: {e}"))?
        );
    } else {
        print_summary(
            &cfg,
            &config_path,
            &layout,
            mode,
            &service_state,
            &db_note,
            password_generated,
            jwt_generated,
            firewall_note.as_deref(),
        );
    }

    if opts.open && !opts.no_start {
        let _ = open_target(&cfg.console_url());
    }
    Ok(())
}

fn prompt_answers(
    opts: &SetupOpts,
    layout: &Layout,
    existing: Option<&WinConfig>,
) -> Result<Answers, String> {
    println!("=== PingWAF for Windows 首次配置向导 ===");
    println!("数据目录: {}", layout.data_dir.display());
    println!("直接回车使用方括号中的默认值。\n");

    let db_default = opts.db_url.clone();
    let db_url = prompt("PostgreSQL 连接串", &db_default)?;
    let admin_default = opts.admin_addr.clone();
    let admin_addr = prompt("控制台监听地址", &admin_default)?;
    if split_host_port(&admin_addr).is_none() {
        return Err(format!(
            "监听地址格式无效: {admin_addr}（应为 host:port）"
        ));
    }
    let grpc_default = opts.grpc_addr.clone();
    let grpc_addr = prompt("gRPC 监听地址", &grpc_default)?;
    let email_default = opts.admin_email.clone();
    let admin_email = prompt("管理员邮箱", &email_default)?;

    let existing_note = if existing.is_some() {
        "（留空保留已有密码）"
    } else {
        "（留空自动生成随机密码）"
    };
    let pwd_input = prompt(&format!("管理员密码{existing_note}"), "")?;
    let admin_password = if pwd_input.is_empty() {
        None
    } else {
        Some(pwd_input)
    };

    let fw_default = opts.firewall.clone().unwrap_or_default();
    let fw_input = prompt(
        "需要放行的 TCP 端口（逗号分隔，如 9080,80,443；留空不放行）",
        &fw_default,
    )?;
    let firewall = if fw_input.trim().is_empty() {
        None
    } else {
        Some(fw_input)
    };

    let _ = existing;
    Ok(Answers {
        db_url,
        admin_addr,
        grpc_addr,
        admin_email,
        admin_password,
        firewall,
    })
}

fn prompt(label: &str, default: &str) -> Result<String, String> {
    if default.is_empty() {
        print!("{label}: ");
    } else {
        print!("{label} [{default}]: ");
    }
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let read = std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("读取输入失败: {e}"))?;
    if read == 0 {
        return Ok(default.to_string());
    }
    let value = line.trim();
    Ok(if value.is_empty() {
        default.to_string()
    } else {
        value.to_string()
    })
}

async fn wait_healthy(
    cfg: &WinConfig,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut last_error;
    loop {
        match probe_health(
            &cfg.admin_addr,
            cfg.tls_enabled,
            Duration::from_secs(2),
        ) {
            Ok(probe) if probe.healthy() => return Ok(()),
            Ok(probe) => {
                last_error = format!(
                    "健康检查返回 status={:?} database={:?} (HTTP {})",
                    probe.status, probe.database, probe.status_code
                );
            },
            Err(err) => last_error = err,
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "PingWAF 在 {} 秒内未就绪（{}）\n地址: {}",
                timeout.as_secs(),
                last_error,
                cfg.console_url()
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn service_status_label(state: &ServiceState) -> String {
    match state {
        ServiceState::Running => "运行中".to_string(),
        ServiceState::Stopped => "已停止".to_string(),
        ServiceState::StartPending => "正在启动".to_string(),
        ServiceState::StopPending => "正在停止".to_string(),
        other => other.label().to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn print_summary(
    cfg: &WinConfig,
    config_path: &PathBuf,
    layout: &Layout,
    mode: &str,
    service_state: &str,
    db_note: &str,
    password_generated: bool,
    jwt_generated: bool,
    firewall_note: Option<&str>,
) {
    println!();
    println!("PingWAF 已配置完成");
    println!("──────────────────────────────────────────────");
    println!("控制台地址    : {}", cfg.console_url());
    println!("管理员邮箱    : {}", cfg.admin_email);
    if password_generated {
        println!(
            "管理员密码    : {}  （仅本次显示，请立即保存）",
            cfg.admin_password
        );
    } else {
        println!("管理员密码    : （使用已有/指定的密码）");
    }
    println!("配置文件      : {}", config_path.display());
    println!("数据目录      : {}", layout.data_dir.display());
    println!(
        "运行方式      : {}",
        if mode == "service" {
            "Windows 服务 PingWAF"
        } else {
            "用户模式（当前账号）"
        }
    );
    println!("运行状态      : {service_state}");
    println!("数据库        : {db_note}");
    if jwt_generated {
        println!("JWT 密钥      : 已生成 64 位随机密钥并写入配置文件");
    }
    if let Some(note) = firewall_note {
        println!("防火墙        : {note}");
    }
    println!("诊断命令      : pingwaf doctor");
    println!("日志目录      : {}", layout.logs_dir().display());
    println!("──────────────────────────────────────────────");
    println!(
        "提示: 控制台使用自签证书，首次打开浏览器提示“不安全”时请选择“继续访问”；接着运行 `pingwaf desktop` 打开托盘控制中心。"
    );
    if password_generated {
        println!(
            "请在浏览器打开 {} 并使用上面的邮箱与密码登录。",
            cfg.console_url()
        );
    }
}

/// ACL entries that may access the configuration directory: SYSTEM and the
/// Administrators group (by well-known SID so the entries work on localized
/// Windows), plus the current user when it is not already covered.
/// A file uses `:F`, a directory the inheritable `:(OI)(CI)F` so files
/// created later inherit the same protection. The entries themselves live in
/// [`crate::win::acl`] so `doctor` can print the identical remediation.
fn acl_grant_entries(user: &str) -> Vec<String> {
    crate::win::acl::file_grant_entries(user)
}

fn acl_dir_grant_entries(user: &str) -> Vec<String> {
    crate::win::acl::dir_grant_entries(user)
}

/// Restricts a file or directory to SYSTEM, Administrators and the current
/// user. `icacls /grant:r` accepts one trustee per argument, so every entry
/// is passed separately. On a directory the entries are inheritable, so
/// files created later inherit the same protection. Failure is reported
/// loudly: the data directory holds the JWT secret, the initial admin
/// password and the database password.
fn tighten_acl(path: &std::path::Path, entries: &[String]) {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let path_str = path.display().to_string().replace('/', "\\");
    let mut args: Vec<&str> = vec![&path_str, "/inheritance:r", "/grant:r"];
    args.extend(entries.iter().map(String::as_str));
    let result = crate::win::util::run_hidden("icacls", &args);
    if !result.is_some_and(|o| o.status.success()) {
        // The manual command must match the target: a directory needs the
        // inheritable `:(OI)(CI)F` form, a plain `:F` would leave files
        // created later without the Administrators entry.
        let command = crate::win::acl::remediation_command(
            &path_str,
            &user,
            path.is_dir(),
        );
        eprintln!(
            "[!] 未能收紧 {} 的访问权限：PingWAF 数据目录（含配置中的 JWT 密钥、管理员与数据库口令）可能对本机其他用户可读。请以管理员身份运行 `{command}` 手工修复。",
            path.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acl_entries_are_one_trustee_each_with_well_known_sids() {
        assert_eq!(
            acl_grant_entries("alice"),
            vec![
                "*S-1-5-18:F".to_string(),
                "*S-1-5-32-544:F".to_string(),
                "alice:F".to_string(),
            ]
        );
        // Empty or wildcard user names are skipped instead of reaching icacls.
        assert_eq!(acl_grant_entries("  ").len(), 2);
        assert_eq!(acl_grant_entries("*S-1-1-0").len(), 2);
        // Directories use inheritable entries so new files inherit them.
        assert_eq!(
            acl_dir_grant_entries("alice"),
            vec![
                "*S-1-5-18:(OI)(CI)F".to_string(),
                "*S-1-5-32-544:(OI)(CI)F".to_string(),
                "alice:(OI)(CI)F".to_string(),
            ]
        );
    }

    /// N1: the manual-fix hint printed when `icacls` fails must use the
    /// directory form for a directory and the file form for a file.
    #[test]
    fn manual_fix_hint_matches_the_target_type() {
        let dir = std::env::temp_dir().join("pingwaf-acl-hint-dir");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("pingwaf.toml");
        let _ = std::fs::write(&file, b"x");
        let user = "alice";

        let dir_hint = crate::win::acl::remediation_command(
            &dir.display().to_string().replace('/', "\\"),
            user,
            dir.is_dir(),
        );
        assert!(dir_hint.contains("*S-1-5-18:(OI)(CI)F"));
        assert!(dir_hint.contains("*S-1-5-32-544:(OI)(CI)F"));
        assert!(dir_hint.contains("alice:(OI)(CI)F"));

        let file_hint = crate::win::acl::remediation_command(
            &file.display().to_string().replace('/', "\\"),
            user,
            file.is_dir(),
        );
        assert!(file_hint.ends_with("*S-1-5-32-544:F alice:F"));
        assert!(!file_hint.contains("(OI)"));

        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);
    }
}
