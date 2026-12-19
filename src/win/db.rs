//! PostgreSQL readiness checks for `setup` and `doctor`.

use std::time::Duration;

use sea_orm::{ConnectionTrait, Database, DatabaseConnection};

/// Result of ensuring the target database exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnsureOutcome {
    /// The database already existed and accepted a connection.
    AlreadyExists,
    /// The database was created on the same PostgreSQL instance.
    Created,
}

/// Connects and runs `SELECT 1`, reporting a readable error.
pub async fn check_database(
    db_url: &str,
    timeout: Duration,
) -> Result<(), String> {
    let probe = async {
        let conn = Database::connect(db_url)
            .await
            .map_err(|e| format_db_error(db_url, &e.to_string()))?;
        conn.execute_unprepared("SELECT 1").await.map_err(|e| {
            format!("数据库查询失败: {}", first_line(&e.to_string()))
        })?;
        let _ = conn.close().await;
        Ok::<(), String>(())
    };
    match tokio::time::timeout(timeout, probe).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "连接数据库超时（{} 秒），请检查 PostgreSQL 服务是否启动、端口是否可达\n\
             连接串: {}",
            timeout.as_secs(),
            crate::win::config::redact_db_url(db_url)
        )),
    }
}

/// Connects to the target database, creating it on the same instance when it
/// does not exist yet.
pub async fn ensure_database(
    db_url: &str,
    timeout: Duration,
) -> Result<EnsureOutcome, String> {
    match check_database(db_url, timeout).await {
        Ok(()) => return Ok(EnsureOutcome::AlreadyExists),
        Err(err) if is_missing_database(&err) => {},
        Err(err) => return Err(err),
    }

    let parsed = url::Url::parse(db_url).map_err(|e| {
        format!(
            "数据库连接串无法解析（{}）: {e}",
            crate::win::config::redact_db_url(db_url)
        )
    })?;
    let db_name = parsed.path().trim_start_matches('/').to_string();
    if db_name.is_empty() {
        return Err(format!(
            "数据库连接串缺少数据库名: {}",
            crate::win::config::redact_db_url(db_url)
        ));
    }
    if !db_name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!(
            "数据库名 {db_name:?} 含不支持的字符，无法自动创建，请手工创建"
        ));
    }
    let mut admin_url = parsed.clone();
    admin_url.set_path("/postgres");
    let admin_url_str = admin_url.to_string();
    let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let create_sql = format!("CREATE DATABASE {}", quote(&db_name));

    let create = async {
        let conn = Database::connect(&admin_url_str)
            .await
            .map_err(|e| {
                format!(
                    "无法连接 PostgreSQL 实例（{}）以创建数据库 {db_name}: {}\n\
                     请确认 PostgreSQL 已启动、账号有 CREATEDB 权限，或手工执行: {create_sql}",
                    crate::win::config::redact_db_url(&admin_url_str),
                    first_line(&e.to_string())
                )
            })?;
        let result = conn.execute_unprepared(&create_sql).await;
        let _ = conn.close().await;
        match result {
            Ok(_) => Ok(()),
            Err(e) => {
                let text = e.to_string();
                // A concurrent setup may have created it first.
                if text.to_ascii_lowercase().contains("already exists") {
                    Ok(())
                } else {
                    Err(format!(
                        "创建数据库 {db_name} 失败: {}\n请使用有 CREATEDB 权限的账号，或手工执行: {create_sql}",
                        first_line(&text)
                    ))
                }
            },
        }
    };
    match tokio::time::timeout(timeout, create).await {
        Ok(Ok(())) => {},
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Err(format!(
                "创建数据库超时（{} 秒）: {create_sql}",
                timeout.as_secs()
            ));
        },
    }

    check_database(db_url, timeout).await?;
    Ok(EnsureOutcome::Created)
}

fn is_missing_database(message: &str) -> bool {
    message.to_ascii_lowercase().contains("does not exist")
}

fn first_line(message: &str) -> String {
    message
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(message)
        .trim()
        .to_string()
}

fn format_db_error(db_url: &str, raw: &str) -> String {
    let redacted = crate::win::config::redact_db_url(db_url);
    let text = first_line(raw);
    let hint = if text.contains("does not exist") {
        "目标数据库不存在（setup 会尝试自动创建）"
    } else if text.contains("password authentication failed") {
        "账号或密码错误，请核对连接串中的用户名/密码"
    } else if text.contains("Connection refused")
        || text.contains("connect error")
        || text.contains("os error 10061")
    {
        "无法连接 PostgreSQL：请确认 PostgreSQL 服务已启动并监听该端口"
    } else if text.contains("timeout") {
        "连接超时：请检查防火墙或 PostgreSQL 的 listen_addresses"
    } else {
        "请检查 PostgreSQL 服务状态、账号权限与 pg_hba.conf"
    };
    format!("数据库连接失败: {text}\n连接串: {redacted}\n建议: {hint}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_database_detection() {
        assert!(is_missing_database(
            "error returned from database: database \"pingwaf\" does not exist"
        ));
        assert!(!is_missing_database("password authentication failed"));
    }

    #[test]
    fn error_formatter_redacts_password_and_adds_hint() {
        let msg = format_db_error(
            "postgres://pingwaf:s3cret@127.0.0.1:5432/pingwaf",
            "error: password authentication failed for user \"pingwaf\"",
        );
        assert!(!msg.contains("s3cret"));
        assert!(msg.contains("账号或密码错误"));
        assert!(msg.contains("pingwaf:***@127.0.0.1:5432/pingwaf"));
    }

    #[test]
    fn first_line_trims_blank_leading_lines() {
        assert_eq!(first_line("\n  hello \nworld"), "hello");
    }
}
