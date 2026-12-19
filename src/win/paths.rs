//! Well-known locations for the Windows desktop layout.
//!
//! Program files live under `%ProgramFiles%\PingWAF`; everything mutable lives
//! under `%ProgramData%\PingWAF` so upgrades and uninstalls never lose data.

use std::path::{Path, PathBuf};

pub const SERVICE_NAME: &str = "PingWAF";
pub const SERVICE_DISPLAY_NAME: &str = "PingWAF Web Application Firewall";
pub const SERVICE_DESCRIPTION: &str = "PingWAF 控制台、API 与数据面一体化服务";

/// `%ProgramData%\PingWAF`, or `PINGWAF_DATA_DIR` when set.
pub fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("PINGWAF_DATA_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    {
        if let Some(pd) = std::env::var_os("ProgramData")
            && !pd.is_empty()
        {
            return PathBuf::from(pd).join("PingWAF");
        }
        return PathBuf::from(r"C:\ProgramData\PingWAF");
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("./data")
    }
}

/// Directory layout derived from one data directory.
#[derive(Clone, Debug)]
pub struct Layout {
    pub data_dir: PathBuf,
}

impl Layout {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let data_dir = match data_dir {
            Some(dir) => dir.to_path_buf(),
            None => default_data_dir(),
        };
        Self { data_dir }
    }

    /// Builds the layout from `--data-dir` / `--config` overrides. When only a
    /// config path is given, the data directory is its grandparent if the
    /// file sits in a `config` folder, otherwise the file's parent.
    pub fn from_args(data_dir: Option<&Path>, config: Option<&Path>) -> Self {
        if let Some(dir) = data_dir {
            return Self::new(Some(dir));
        }
        if let Some(cfg) = config {
            let parent = cfg.parent().unwrap_or_else(|| Path::new("."));
            let is_config_dir = parent
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("config"));
            let base = if is_config_dir {
                parent.parent().unwrap_or(parent)
            } else {
                parent
            };
            let base = if base.as_os_str().is_empty() {
                Path::new(".")
            } else {
                base
            };
            return Self {
                data_dir: base.to_path_buf(),
            };
        }
        Self::new(None)
    }

    pub fn config_dir(&self) -> PathBuf {
        self.data_dir.join("config")
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir().join("pingwaf.toml")
    }

    pub fn install_json(&self) -> PathBuf {
        self.config_dir().join("install.json")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn log_service(&self) -> PathBuf {
        self.logs_dir().join("pingwaf-service.log")
    }

    pub fn log_user(&self) -> PathBuf {
        self.logs_dir().join("pingwaf-user.log")
    }

    pub fn run_dir(&self) -> PathBuf {
        self.data_dir.join("run")
    }

    pub fn user_mode_json(&self) -> PathBuf {
        self.run_dir().join("user-mode.json")
    }

    pub fn desktop_instance(&self) -> PathBuf {
        self.run_dir().join("desktop.instance")
    }

    pub fn data_subdir(&self) -> PathBuf {
        self.data_dir.join("data")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.data_subdir().join("cache")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    /// Creates the full directory tree (config, logs, run, data/cache,
    /// backups). Existing directories are left untouched.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [
            self.data_dir.clone(),
            self.config_dir(),
            self.logs_dir(),
            self.run_dir(),
            self.cache_dir(),
            self.backups_dir(),
        ] {
            std::fs::create_dir_all(&dir)?;
        }
        Ok(())
    }
}

/// The current `pingwaf.exe` path.
pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("pingwaf.exe"))
}

/// Metadata persisted next to the configuration (`install.json`). Contains no
/// secrets.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstallInfo {
    pub version: String,
    pub service_name: String,
    pub config_path: String,
    pub admin_addr: String,
    pub installed_at: String,
}

/// Seconds since the Unix epoch.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// RFC 3339 UTC timestamp for `install.json`.
pub fn rfc3339_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Paths are built with `join` from the platform temp dir so the tests
    // exercise the same parent / grandparent logic on Windows and Linux.
    #[test]
    fn layout_from_config_in_config_dir_uses_grandparent() {
        let root = std::env::temp_dir().join("pingwaf-paths-test-data");
        let config = root.join("config").join("pingwaf.toml");
        let layout = Layout::from_args(None, Some(&config));
        assert_eq!(layout.data_dir, root);
        assert_eq!(layout.config_path(), config);
        assert_eq!(
            layout.log_user(),
            root.join("logs").join("pingwaf-user.log")
        );
    }

    #[test]
    fn explicit_data_dir_wins() {
        let data = std::env::temp_dir().join("pingwaf-paths-custom");
        let config = std::env::temp_dir()
            .join("pingwaf-paths-other")
            .join("config")
            .join("pingwaf.toml");
        let layout = Layout::from_args(Some(&data), Some(&config));
        assert_eq!(layout.data_dir, data);
    }

    #[test]
    fn layout_from_plain_config_dir_uses_parent() {
        let root = std::env::temp_dir().join("pingwaf-paths-local");
        let config = root.join("local.toml");
        let layout = Layout::from_args(None, Some(&config));
        assert_eq!(layout.data_dir, root);
    }
}
