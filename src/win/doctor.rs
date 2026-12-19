//! `pingwaf doctor`: one pass of actionable checks for the Windows install.

use std::io::Write;
use std::time::Duration;

use crate::cli::DoctorOpts;
use crate::win::config::{WinConfig, redact_db_url};
use crate::win::db::check_database;
use crate::win::net::{probe_health, split_host_port};
use crate::win::paths::{Layout, SERVICE_NAME};
use crate::win::service::{
    ServiceState, UserModeState, firewall_present, service_status,
    user_mode_state,
};
use crate::win::util::human_size;

#[derive(Debug, Clone)]
pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    pub status: &'static str, // pass | warn | fail
    pub detail: String,
    pub fix: Option<String>,
}

impl Check {
    fn pass(
        id: &'static str,
        title: &'static str,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            id,
            title,
            status: "pass",
            detail: detail.into(),
            fix: None,
        }
    }

    fn warn(
        id: &'static str,
        title: &'static str,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            id,
            title,
            status: "warn",
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }

    fn fail(
        id: &'static str,
        title: &'static str,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            id,
            title,
            status: "fail",
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

/// Runs all checks and returns `(ok, checks)`.
pub async fn collect(opts: &DoctorOpts) -> (bool, Vec<Check>) {
    let layout =
        Layout::from_args(opts.data_dir.as_deref(), opts.config.as_deref());
    let config_path =
        opts.config.clone().unwrap_or_else(|| layout.config_path());
    let timeout = Duration::from_secs(opts.timeout.max(1));
    let mut checks = Vec::new();

    // 1. platform
    checks.push(Check::pass(
        "platform",
        "运行平台",
        format!(
            "{} {} · {}",
            std::env::consts::OS,
            std::env::consts::ARCH,
            crate::version::version_banner()
        ),
    ));

    // 2. config
    let loaded = WinConfig::load(&config_path);
    let (admin_addr, tls_enabled, db_url) = match &loaded {
        Ok(cfg) => {
            checks.push(Check::pass(
                "config",
                "配置文件",
                format!("{} 可解析", config_path.display()),
            ));
            (cfg.admin_addr.clone(), cfg.tls_enabled, cfg.db_url.clone())
        },
        Err(err) => {
            checks.push(Check::fail(
                "config",
                "配置文件",
                format!("{}: {err}", config_path.display()),
                "运行 `pingwaf setup` 生成配置文件",
            ));
            let env_db = std::env::var("PINGWAF_DB_URL").ok();
            let (addr, tls, _, db) = WinConfig::probe_settings(&config_path);
            (addr, tls, env_db.unwrap_or(db))
        },
    };

    // 3. data_dir writable
    let data_dir = layout.data_dir.clone();
    let probe_file = data_dir.join(format!(".doctor-{}", std::process::id()));
    let writable = std::fs::create_dir_all(&data_dir).is_ok()
        && std::fs::write(&probe_file, b"ok").is_ok();
    let _ = std::fs::remove_file(&probe_file);
    if writable {
        checks.push(Check::pass(
            "data_dir",
            "数据目录",
            format!("{} 可写", data_dir.display()),
        ));
    } else {
        checks.push(Check::fail(
            "data_dir",
            "数据目录",
            format!("{} 不可写或无法创建", data_dir.display()),
            "以管理员身份运行，或检查目录权限/磁盘空间；也可用 --data-dir 指定其它目录",
        ));
    }

    // 4. database
    if db_url.trim().is_empty() {
        checks.push(Check::fail(
            "database",
            "数据库",
            "未配置数据库连接串",
            "运行 `pingwaf setup --db-url postgres://用户:密码@127.0.0.1:5432/pingwaf`",
        ));
    } else {
        let redacted = redact_db_url(&db_url);
        match check_database(&db_url, timeout).await {
            Ok(()) => checks.push(Check::pass(
                "database",
                "数据库",
                format!("连接成功（{redacted}）"),
            )),
            Err(err) => checks.push(Check::fail(
                "database",
                "数据库",
                format!("连接失败（{redacted}）: {}", first_line(&err)),
                "确认 PostgreSQL 服务已启动且端口可达；核对账号密码；修复后重跑 `pingwaf setup`",
            )),
        }
    }

    // 5. control plane /healthz
    let health = probe_health(&admin_addr, tls_enabled, timeout);
    match &health {
        Ok(probe) if probe.healthy() => checks.push(Check::pass(
            "control_plane",
            "控制面健康检查",
            format!(
                "{}://{admin_addr} 返回 status=ok database=up",
                if tls_enabled { "https" } else { "http" }
            ),
        )),
        Ok(probe) => checks.push(Check::fail(
            "control_plane",
            "控制面健康检查",
            format!(
                "HTTP {} status={:?} database={:?}",
                probe.status_code, probe.status, probe.database
            ),
            "数据库不可用或控制面异常：查看日志目录中的 pingwaf-service.log / pingwaf-user.log",
        )),
        Err(err) => checks.push(Check::fail(
            "control_plane",
            "控制面健康检查",
            format!("{admin_addr}: {err}"),
            "先启动 PingWAF：`pingwaf service start`；若已启动请查看日志",
        )),
    }

    // 6. runtime
    let service = service_status(SERVICE_NAME);
    let user_state = user_mode_state(&layout);
    match &service {
        Ok(Some(info)) if info.state == ServiceState::Running => {
            checks.push(Check::pass(
                "runtime",
                "运行状态",
                format!("Windows 服务 {SERVICE_NAME} 运行中（PID {}）", info.pid),
            ));
        },
        Ok(Some(info)) => {
            checks.push(Check::warn(
                "runtime",
                "运行状态",
                format!("Windows 服务 {SERVICE_NAME} {}", info.state.label()),
                "运行 `pingwaf service start` 启动服务",
            ));
        },
        Ok(None) => match user_state {
            UserModeState::Running { pid } => checks.push(Check::pass(
                "runtime",
                "运行状态",
                format!("用户模式运行中（PID {pid}，未安装 Windows 服务）"),
            )),
            // The process exists but cannot be inspected: never claim it is
            // not running.
            UserModeState::Unreachable { pid } => checks.push(Check::warn(
                "runtime",
                "运行状态",
                format!(
                    "用户模式进程 PID {pid} 存在但无法查询（权限不足），无法确认其状态"
                ),
                "以启动它的同一权限（通常为管理员）运行 `pingwaf doctor`",
            )),
            UserModeState::NotRunning => checks.push(Check::fail(
                "runtime",
                "运行状态",
                "未发现运行中的服务或用户模式进程",
                "运行 `pingwaf service start` 或 `pingwaf setup`",
            )),
        },
        Err(err) => match user_state {
            UserModeState::Running { pid } => checks.push(Check::pass(
                "runtime",
                "运行状态",
                format!("用户模式运行中（PID {pid}）；当前无管理员权限，未检查 Windows 服务"),
            )),
            UserModeState::Unreachable { pid } => checks.push(Check::warn(
                "runtime",
                "运行状态",
                format!(
                    "用户模式进程 PID {pid} 存在但无法查询（权限不足）；Windows 服务查询同样失败: {err}"
                ),
                "以管理员身份运行 `pingwaf doctor` 可获得完整结果",
            )),
            UserModeState::NotRunning => checks.push(Check::warn(
                "runtime",
                "运行状态",
                format!("无法查询 Windows 服务: {err}"),
                "以管理员身份运行 `pingwaf doctor` 可获得完整结果",
            )),
        },
    }

    // 7. listening ports
    let admin_port =
        split_host_port(&admin_addr).map(|(_, p)| p).unwrap_or(9080);
    let grpc_addr = loaded
        .as_ref()
        .map(|cfg| cfg.grpc_addr.clone())
        .unwrap_or_else(|_| "127.0.0.1:9090".to_string());
    let mut closed = Vec::new();
    for (label, addr) in [
        ("控制台", admin_addr.as_str()),
        ("gRPC", grpc_addr.as_str()),
    ] {
        if let Some((host, port)) = split_host_port(addr) {
            let target = if host == "0.0.0.0" || host.is_empty() {
                "127.0.0.1".to_string()
            } else {
                host
            };
            let connected = std::net::TcpStream::connect_timeout(
                &match format!("{target}:{port}")
                    .parse::<std::net::SocketAddr>()
                {
                    Ok(socket) => socket,
                    Err(_) => match (target.as_str(), port)
                        .to_socket_addrs_first()
                    {
                        Some(socket) => socket,
                        None => {
                            closed.push(format!("{label} {addr}（地址无效）"));
                            continue;
                        },
                    },
                },
                Duration::from_millis(800),
            )
            .is_ok();
            if !connected {
                closed.push(format!("{label} {addr}"));
            }
        }
    }
    if closed.is_empty() {
        checks.push(Check::pass(
            "ports",
            "监听端口",
            format!("控制台 {admin_addr}、gRPC {grpc_addr} 均在监听"),
        ));
    } else {
        checks.push(Check::fail(
            "ports",
            "监听端口",
            format!("未监听: {}", closed.join("、")),
            "可能端口被占用或服务未启动：检查日志中的 bind/端口错误，或修改配置中的监听地址",
        ));
    }

    // 8. TLS handshake
    if tls_enabled {
        match &health {
            Ok(_) => checks.push(Check::pass(
                "tls",
                "TLS 证书",
                "HTTPS 握手成功（自签证书；浏览器首次访问需选择“继续访问”）",
            )),
            Err(err) => checks.push(Check::fail(
                "tls",
                "TLS 证书",
                format!("HTTPS 握手失败: {err}"),
                "确认控制面已启动并启用 TLS；如在浏览器看到证书警告，请核对访问地址与证书 SAN",
            )),
        }
    } else {
        checks.push(Check::pass(
            "tls",
            "TLS 证书",
            "tls_enabled=false（HTTP，仅建议在本机/反向代理后使用）",
        ));
    }

    // 9. logs
    let logs_dir = layout.logs_dir();
    let mut log_parts = Vec::new();
    for name in ["pingwaf-service.log", "pingwaf-user.log"] {
        let path = logs_dir.join(name);
        if let Ok(meta) = std::fs::metadata(&path) {
            log_parts.push(format!("{name} {}", human_size(meta.len())));
        }
    }
    if log_parts.is_empty() {
        checks.push(Check::warn(
            "logs",
            "日志",
            format!("{} 下尚无服务日志", logs_dir.display()),
            "启动服务后会自动写入日志；若刚启动请稍候重试",
        ));
    } else {
        checks.push(Check::pass(
            "logs",
            "日志",
            format!("{}（{}）", log_parts.join("，"), logs_dir.display()),
        ));
    }

    // 10. firewall (informational)
    let rules = firewall_present(&[admin_port], admin_port);
    let (rule_name, present) = rules
        .first()
        .cloned()
        .unwrap_or((format!("PingWAF Console (TCP {admin_port})"), false));
    if present {
        checks.push(Check::pass(
            "firewall",
            "防火墙",
            format!("已存在入站规则 {rule_name}"),
        ));
    } else {
        checks.push(Check::warn(
            "firewall",
            "防火墙",
            format!("未发现入站规则 {rule_name}（仅本机访问可忽略）"),
            "需要局域网访问时，以管理员身份运行 `pingwaf setup --firewall 9080`（端口按需）",
        ));
    }

    // 11. data-directory ACL audit (read-only, never modifies permissions)
    checks.push(acl_check(&layout, &config_path));

    let ok = checks.iter().all(|c| c.status != "fail");
    (ok, checks)
}

/// Audits the data-directory tree for ACEs that still grant access to broad
/// principals (`BUILTIN\Users`, `Everyone`, `Authenticated Users`, `Guests`).
///
/// Only `pingwaf setup` tightens the tree; directories created by the MSI or
/// by `Layout::ensure_dirs` (also called by the service host running as
/// LocalSystem) keep the inherited `%ProgramData%` permissions. This check
/// therefore only *reports* — it never runs `icacls /grant`.
fn acl_check(layout: &Layout, config_path: &std::path::Path) -> Check {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let targets = crate::win::acl::audit_targets(layout, config_path);
    let tree = crate::win::acl::audit_paths(&targets, &user);
    let data_dir = layout.data_dir.display().to_string().replace('/', "\\");
    let command = crate::win::acl::remediation_command(&data_dir, &user, true);

    if !tree.broad.is_empty() {
        let mut detail = String::new();
        for (path, aces) in tree.broad.iter().take(4) {
            let name = short_name(layout, path);
            detail.push_str(&format!("{name}（{}）", aces.join("、")));
        }
        if tree.broad.len() > 4 {
            detail.push_str(&format!(" 等 {} 处", tree.broad.len()));
        }
        return Check::warn(
            "acl",
            "数据目录权限",
            format!("以下路径仍允许本机其他用户访问: {detail}"),
            format!(
                "以管理员身份运行 `{command}` 收紧数据目录（目录用 (OI)(CI)F）；其余子目录同理。已存在的子文件可能仍保留旧权限：可在命令末尾加 /T 递归处理，或重新运行 `pingwaf setup`（会重新收紧整个数据目录树）"
            ),
        );
    }

    if !tree.inconclusive.is_empty() {
        let names: Vec<String> = tree
            .inconclusive
            .iter()
            .take(4)
            .map(|(path, _)| short_name(layout, path))
            .collect();
        return Check::warn(
            "acl",
            "数据目录权限",
            format!(
                "无法完整确认 {} 的访问权限（icacls 失败或含无法识别的本地化账户名）",
                names.join("、")
            ),
            format!(
                "以管理员身份运行 `pingwaf doctor` 重试；若仍无法确认，请手工执行 `{command}`，或重新运行 `pingwaf setup`"
            ),
        );
    }

    if tree.checked.is_empty() {
        return Check::pass(
            "acl",
            "数据目录权限",
            "数据目录尚未创建，没有可审计的路径",
        );
    }

    Check::pass(
        "acl",
        "数据目录权限",
        format!(
            "已审计 {} 个路径：仅 SYSTEM、Administrators 与当前用户可访问",
            tree.checked.len()
        ),
    )
}

/// Path shown in the report: relative to the data directory when possible.
fn short_name(layout: &Layout, path: &std::path::Path) -> String {
    path.strip_prefix(&layout.data_dir)
        .map(|rest| {
            let rest = rest.display().to_string();
            if rest.is_empty() {
                ".".to_string()
            } else {
                rest
            }
        })
        .unwrap_or_else(|_| path.display().to_string())
}

fn first_line(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(text)
        .trim()
        .to_string()
}

trait FirstSocketAddr {
    fn to_socket_addrs_first(self) -> Option<std::net::SocketAddr>;
}

impl FirstSocketAddr for (&str, u16) {
    fn to_socket_addrs_first(self) -> Option<std::net::SocketAddr> {
        use std::net::ToSocketAddrs;
        self.to_socket_addrs().ok()?.next()
    }
}

/// Renders the human-readable report.
pub fn render_human(ok: bool, checks: &[Check]) -> String {
    let mut out = String::new();
    out.push_str("PingWAF 诊断\n");
    out.push_str("──────────────────────────────────────────────\n");
    for check in checks {
        let mark = match check.status {
            "pass" => "✓",
            "warn" => "!",
            _ => "✗",
        };
        out.push_str(&format!("[{mark}] {}: {}\n", check.title, check.detail));
        if let Some(fix) = &check.fix {
            out.push_str(&format!("    建议: {fix}\n"));
        }
    }
    let passed = checks.iter().filter(|c| c.status == "pass").count();
    let warned = checks.iter().filter(|c| c.status == "warn").count();
    let failed = checks.iter().filter(|c| c.status == "fail").count();
    out.push_str("──────────────────────────────────────────────\n");
    out.push_str(&format!(
        "共 {} 项：{passed} 通过 / {warned} 警告 / {failed} 失败\n",
        checks.len()
    ));
    out.push_str(if ok {
        "结论: 系统可用\n"
    } else {
        "结论: 存在失败项，请按建议修复后重新运行 `pingwaf doctor`\n"
    });
    out
}

/// JSON document for `--json`.
pub fn render_json(ok: bool, checks: &[Check]) -> String {
    let items: Vec<serde_json::Value> = checks
        .iter()
        .map(|c| {
            serde_json::json!({
                "id": c.id,
                "title": c.title,
                "status": c.status,
                "detail": c.detail,
                "fix": c.fix,
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": ok,
        "checks": items,
    }))
    .unwrap_or_else(|_| "{}".to_string())
}

/// Runs the doctor command and returns the process exit code (0 or 1).
pub async fn run(opts: &DoctorOpts) -> i32 {
    let (ok, checks) = collect(opts).await;
    if opts.json {
        println!("{}", render_json(ok, &checks));
    } else {
        print!("{}", render_human(ok, &checks));
        let _ = std::io::stdout().flush();
    }
    if ok { 0 } else { 1 }
}

/// Convenience for tests: a summary line of a check list.
#[cfg(test)]
pub fn summary_line(checks: &[Check]) -> String {
    let failed = checks.iter().filter(|c| c.status == "fail").count();
    let warned = checks.iter().filter(|c| c.status == "warn").count();
    let passed = checks.len() - failed - warned;
    format!("{} 通过 / {warned} 警告 / {failed} 失败", passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_report_marks_each_status_and_summarizes() {
        let checks = vec![
            Check::pass("a", "配置", "ok"),
            Check::warn("b", "防火墙", "未配置", "运行 setup --firewall"),
            Check::fail("c", "数据库", "连接失败", "启动 PostgreSQL"),
        ];
        let text = render_human(false, &checks);
        assert!(text.contains("[✓] 配置: ok"));
        assert!(text.contains("[!] 防火墙: 未配置"));
        assert!(text.contains("[✗] 数据库: 连接失败"));
        assert!(text.contains("建议: 启动 PostgreSQL"));
        assert!(text.contains("1 通过 / 1 警告 / 1 失败"));
        assert!(text.contains("存在失败项"));
        assert_eq!(summary_line(&checks), "1 通过 / 1 警告 / 1 失败");
    }

    #[test]
    fn json_report_has_ok_and_checks_array() {
        let checks = vec![Check::pass("config", "配置文件", "ok")];
        let value: serde_json::Value =
            serde_json::from_str(&render_json(true, &checks)).expect("json");
        assert_eq!(value["ok"], true);
        assert_eq!(value["checks"][0]["id"], "config");
        assert_eq!(value["checks"][0]["status"], "pass");
    }

    #[test]
    fn only_failures_make_the_report_not_ok() {
        let warn_only = vec![Check::warn("firewall", "防火墙", "x", "y")];
        assert!(warn_only.iter().all(|c| c.status != "fail"));
    }

    /// The ACL audit is advisory: it must render as a warning and never turn
    /// `pingwaf doctor` into a failing run (it cannot repair anything itself).
    #[test]
    fn acl_audit_warning_keeps_the_report_ok() {
        let checks = vec![
            Check::pass("data_dir", "数据目录", "可写"),
            Check::warn(
                "acl",
                "数据目录权限",
                "以下路径仍允许本机其他用户访问: logs（BUILTIN\\Users:(I)(OI)(CI)(RX)）",
                "以管理员身份运行 `icacls \"C:\\ProgramData\\PingWAF\" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F`",
            ),
        ];
        let text = render_human(true, &checks);
        assert!(text.contains("[!] 数据目录权限"));
        assert!(text.contains("共 2 项：1 通过 / 1 警告 / 0 失败"));
        assert!(text.contains("结论: 系统可用"));
        assert_eq!(summary_line(&checks), "1 通过 / 1 警告 / 0 失败");
        assert!(checks.iter().all(|c| c.status != "fail"));
    }

    #[test]
    fn acl_paths_are_shown_relative_to_the_data_dir() {
        let layout =
            Layout::new(Some(std::path::Path::new("C:\\ProgramData\\PingWAF")));
        assert_eq!(short_name(&layout, &layout.data_dir), ".");
        assert_eq!(
            short_name(&layout, &layout.logs_dir()),
            std::path::Path::new("logs").display().to_string()
        );
        assert_eq!(
            short_name(&layout, std::path::Path::new("D:\\other")),
            "D:\\other"
        );
    }
}
