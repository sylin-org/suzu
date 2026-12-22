use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_LISTEN: &str = "127.0.0.1:7899";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertsConfig {
    /// Enable zero-config in-place hot-number blinking (`sys.hot`) for host metrics.
    pub enabled: bool,
    /// Blink `sys.cpu` when at or above this percentage (None disables).
    pub cpu_warn: Option<u8>,
    /// Blink `sys.mem` when at or above this percentage (None disables).
    pub mem_warn: Option<u8>,
    /// Blink `sys.disk` when at or above this percentage (None disables).
    pub disk_warn: Option<u8>,
    /// Blink `sys.gpu` when at or above this percentage (None disables).
    pub gpu_warn: Option<u8>,
    /// Legacy field retained for config compatibility.
    pub hold_secs: u64,
    /// Legacy field retained for config compatibility.
    pub cooldown_secs: u64,
    /// Percentage points below threshold required to stop blinking and re-arm.
    pub hysteresis: u8,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cpu_warn: Some(90),
            mem_warn: Some(90),
            disk_warn: Some(90),
            gpu_warn: Some(90),
            hold_secs: 10,
            cooldown_secs: 300,
            hysteresis: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub listen: String,
    pub host_name: Option<String>,
    pub overlay_secs: u64,
    pub sample_ms: u64,
    /// Optional explicit filesystem mount point to monitor for `sys.disk`
    /// (defaults to the OS root/system drive: `/` on Unix, `C:\` on Windows).
    pub disk_mount: Option<String>,
    #[serde(default = "default_true")]
    pub auto_update: bool,
    pub devices_dir: Option<PathBuf>,
    pub ignored_ports: Vec<String>,
    pub alerts: AlertsConfig,
    pub ttl_secs: BTreeMap<String, u64>,
    pub keys: BTreeMap<String, String>,
}

impl Default for Config {
    fn default() -> Self {
        let mut ttl_secs = BTreeMap::new();
        ttl_secs.insert("sys.".into(), 10);
        ttl_secs.insert("progress.".into(), 30);
        ttl_secs.insert("badge.".into(), 600);
        ttl_secs.insert("*".into(), 3600);
        Self {
            listen: DEFAULT_LISTEN.into(),
            host_name: None,
            overlay_secs: 6,
            sample_ms: 1000,
            disk_mount: None,
            auto_update: true,
            devices_dir: None,
            ignored_ports: Vec::new(),
            alerts: AlertsConfig::default(),
            ttl_secs,
            keys: BTreeMap::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

impl Config {
    /// Default user-scoped `suzu.toml` path used when `--config` is not passed:
    /// `%APPDATA%\suzu\suzu.toml` on Windows, `$XDG_CONFIG_HOME/suzu/suzu.toml` or
    /// `~/.config/suzu/suzu.toml` on Unix. Created lazily only when a user choice is saved.
    pub fn default_path() -> Option<PathBuf> {
        #[cfg(windows)]
        {
            std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("suzu").join("suzu.toml"))
        }
        #[cfg(not(windows))]
        {
            if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
                && !xdg.is_empty()
            {
                return Some(PathBuf::from(xdg).join("suzu").join("suzu.toml"));
            }
            std::env::var_os("HOME").map(|h| {
                PathBuf::from(h)
                    .join(".config")
                    .join("suzu")
                    .join("suzu.toml")
            })
        }
    }

    pub fn load(path: Option<&Path>) -> Result<(Self, Option<PathBuf>)> {
        let resolved = match path {
            Some(p) => Some(p.to_path_buf()),
            None => Self::default_path(),
        };
        let Some(path) = resolved else {
            return Ok((Self::default(), None));
        };
        if !path.exists() {
            return Ok((Self::default(), Some(path)));
        }
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let cfg: Self =
            toml::from_str(&raw).with_context(|| format!("parsing config {}", path.display()))?;
        Ok((cfg, Some(path)))
    }

    pub fn listen_addr(&self) -> Result<SocketAddr> {
        let addr: SocketAddr = self
            .listen
            .parse()
            .with_context(|| format!("invalid listen address '{}'", self.listen))?;
        if !addr.ip().is_loopback() {
            anyhow::bail!(
                "suzu is loopback-only by design; '{}' is not a loopback address",
                addr
            );
        }
        Ok(addr)
    }

    pub fn resolved_host_name(&self) -> String {
        if let Some(name) = &self.host_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        detect_hostname()
    }

    pub fn overlay_duration(&self) -> Duration {
        Duration::from_secs(self.overlay_secs.clamp(1, 60))
    }

    pub fn sample_interval(&self) -> Duration {
        Duration::from_millis(self.sample_ms.clamp(250, 60_000))
    }

    /// Resolved filesystem mount point monitored for `sys.disk`.
    pub fn resolved_disk_mount(&self) -> String {
        if let Some(m) = self.disk_mount.as_deref() {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        default_root_mount()
    }

    pub fn ttl_for_key(&self, key: &str) -> Option<Duration> {
        let bare = key
            .strip_prefix('@')
            .and_then(|rest| rest.split_once('/').map(|(_, k)| k))
            .unwrap_or(key);
        if bare == "host.name" || bare.starts_with("cfg.") {
            return None;
        }
        let best = self
            .ttl_secs
            .iter()
            .filter(|(prefix, _)| *prefix != "*" && bare.starts_with(prefix.as_str()))
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, secs)| *secs)
            .or_else(|| self.ttl_secs.get("*").copied())
            .unwrap_or(3600);
        Some(Duration::from_secs(best.clamp(1, 86_400)))
    }

    /// Atomic write-then-rename so a crash never corrupts suzu.toml.
    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self).context("serializing config")?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, body)
            .with_context(|| format!("writing temp config {}", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .with_context(|| format!("renaming temp config to {}", path.display()))?;
        Ok(())
    }
}

fn default_root_mount() -> String {
    #[cfg(windows)]
    {
        let drive = std::env::var("SystemDrive")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "C:".into());
        if drive.ends_with('\\') {
            drive
        } else {
            format!("{drive}\\")
        }
    }
    #[cfg(target_os = "linux")]
    {
        // On immutable OSTree / composefs systems (Bluefin, Silverblue, Bazzite, CoreOS),
        // `/` is a tiny read-only overlay (always 100% full); `/var` is the real writable OS volume.
        if Path::new("/run/ostree-booted").exists() {
            return "/var".into();
        }
        "/".into()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        "/".into()
    }
}

fn detect_hostname() -> String {
    sysinfo::System::host_name()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "suzu-host".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_loopback_listen_address() {
        let cfg = Config {
            listen: "0.0.0.0:7899".into(),
            ..Default::default()
        };
        assert!(cfg.listen_addr().is_err());
    }

    #[test]
    fn longest_prefix_ttl_and_permanent_cfg() {
        let cfg = Config::default();
        assert_eq!(cfg.ttl_for_key("sys.cpu"), Some(Duration::from_secs(10)));
        assert_eq!(
            cfg.ttl_for_key("docker.up"),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(cfg.ttl_for_key("cfg.quiet"), None);
        assert_eq!(cfg.ttl_for_key("@esp8266-a1/cfg.rotation"), None);
        assert_eq!(cfg.ttl_for_key("host.name"), None);
    }

    #[test]
    fn atomic_save_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("suzu.toml");
        let mut cfg = Config::default();
        cfg.keys
            .insert("@esp8266-1/cfg.rotation".into(), "90".into());
        cfg.save_atomic(&path).unwrap();
        let (loaded, _) = Config::load(Some(&path)).unwrap();
        assert!(loaded.auto_update);
        assert_eq!(
            loaded
                .keys
                .get("@esp8266-1/cfg.rotation")
                .map(String::as_str),
            Some("90")
        );
    }

    #[test]
    fn auto_update_defaults_true_and_parses_false() {
        let minimal: Config = toml::from_str("").unwrap();
        assert!(minimal.auto_update);
        assert_eq!(minimal.sample_interval(), Duration::from_secs(1));
        assert!(minimal.alerts.enabled);
        assert_eq!(minimal.alerts.cpu_warn, Some(90));
        assert_eq!(minimal.alerts.mem_warn, Some(90));
        assert_eq!(minimal.alerts.disk_warn, Some(90));
        assert_eq!(minimal.alerts.gpu_warn, Some(90));

        let fast: Config = toml::from_str("sample_ms = 50\n").unwrap();
        assert_eq!(fast.sample_interval(), Duration::from_millis(250));

        let disabled: Config =
            toml::from_str("auto_update = false\n[alerts]\nenabled = false\ndisk_warn = 85\n")
                .unwrap();
        assert!(!disabled.auto_update);
        assert!(!disabled.alerts.enabled);
        assert_eq!(disabled.alerts.disk_warn, Some(85));
    }
}
