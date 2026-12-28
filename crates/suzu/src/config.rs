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

/// Preserve whether a mount was requested even if it equals the OS default.
#[derive(Debug, Clone)]
pub struct DiskTarget {
    pub mount: String,
    pub explicit: bool,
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
    /// Distinguish a lazy first save from a vanished configuration.
    #[serde(skip)]
    pub file_present: bool,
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
            file_present: false,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug)]
pub enum SaveOutcome {
    Saved,
    MemoryOnly,
    Failed(anyhow::Error),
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
        if !path.try_exists()? {
            return Ok((Self::default(), Some(path)));
        }
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let mut cfg: Self =
            toml::from_str(&raw).with_context(|| format!("parsing config {}", path.display()))?;
        cfg.validate()?;
        cfg.file_present = true;
        Ok((cfg, Some(path)))
    }

    pub fn validate(&self) -> Result<()> {
        for key in ["sys.cpu", "sys.mem", "sys.gpu", "sys.disk", "sys.hot"] {
            if self
                .ttl_for_key(key)
                .is_some_and(|ttl| self.sample_interval() >= ttl)
            {
                anyhow::bail!("sample_ms must be shorter than the TTL of {key}");
            }
        }
        let a = &self.alerts;
        if a.enabled
            && [a.cpu_warn, a.mem_warn, a.disk_warn, a.gpu_warn]
                .into_iter()
                .flatten()
                .any(|limit| !(1..=100).contains(&limit) || a.hysteresis >= limit)
        {
            anyhow::bail!("alert thresholds must be 1..100 and above hysteresis");
        }
        crate::snapshot::validate_seeds(&self.keys).map_err(anyhow::Error::msg)?;
        Ok(())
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

    pub fn disk_target(&self) -> DiskTarget {
        let explicit = self
            .disk_mount
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty());
        DiskTarget {
            mount: explicit
                .map(str::to_owned)
                .unwrap_or_else(default_root_mount),
            explicit: explicit.is_some(),
        }
    }

    pub fn resolved_disk_mount(&self) -> String {
        self.disk_target().mount
    }

    pub fn ttl_for_key(&self, key: &str) -> Option<Duration> {
        crate::snapshot::ttl_for(&self.ttl_secs, key)
    }

    /// Both API and button writers hold the same config lock. Publish once,
    /// then report persistence separately so a failed save stays visible.
    pub fn commit(
        &mut self,
        store: &crate::snapshot::SnapshotStore,
        path: Option<&Path>,
        patch: &[(&str, Option<&str>)],
    ) -> Result<SaveOutcome, &'static str> {
        store.apply_at(patch, std::time::Instant::now())?;
        let saved = match path {
            Some(path) => self.save_patch(path, patch).map(|_| true),
            None => Ok(false),
        };
        // Keep the comparison base at the last successful disk version.
        // A transient write failure must not turn a retry into a conflict.
        if let Err(error) = saved {
            return Ok(SaveOutcome::Failed(error));
        }
        self.file_present |= path.is_some();
        for &(key, value) in patch {
            match value {
                Some(v) => {
                    self.keys.insert(key.to_owned(), v.to_owned());
                }
                None => {
                    self.keys.remove(key);
                }
            }
        }
        Ok(if path.is_some() {
            SaveOutcome::Saved
        } else {
            SaveOutcome::MemoryOnly
        })
    }

    fn save_patch(&self, path: &Path, patch: &[(&str, Option<&str>)]) -> Result<()> {
        let original = match std::fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !self.file_present => None,
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "cannot reload {}, restore the file before saving",
                        path.display()
                    )
                });
            }
        };
        let body = patch_preferences(original.as_deref().unwrap_or(""), &self.keys, patch)?;
        write_atomic(path, &body, original.as_deref())
    }

    /// Atomic write-then-rename so a crash never corrupts suzu.toml.
    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        let original = if path.try_exists()? {
            Some(std::fs::read_to_string(path)?)
        } else {
            None
        };
        write_atomic(path, &toml::to_string_pretty(self)?, original.as_deref())
    }
}

// Edit only source ranges returned by the existing TOML parser. Reparse
// and compare the entire document before publishing, including unknown keys.
fn patch_preferences(
    text: &str,
    base: &BTreeMap<String, String>,
    patch: &[(&str, Option<&str>)],
) -> Result<String> {
    #[derive(Deserialize)]
    struct Layout {
        keys: Option<toml::Spanned<BTreeMap<String, toml::Spanned<String>>>>,
    }
    let Layout { keys } = toml::from_str(text)?;
    let mut expected = toml::from_str::<toml::Table>(text)?;
    let table = expected
        .entry("keys")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .context("expected TOML keys table")?;
    let mut edits = Vec::new();
    let mut additions = String::new();
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    for &(key, value) in patch {
        let current = table.get(key).and_then(toml::Value::as_str);
        if current != base.get(key).map(String::as_str) && current != value {
            anyhow::bail!("{key} changed on disk, reload before saving");
        }
        let span = keys
            .as_ref()
            .and_then(|k| k.get_ref().get(key))
            .map(|v| v.span());
        if let Some(v) = value {
            let next = toml::Value::String(v.to_owned());
            if let Some(span) = span {
                edits.push((span, next.to_string()));
            } else {
                let name = toml::Value::String(key.to_owned());
                additions.push_str(&format!("{name} = {next}{newline}"));
            }
            table.insert(key.to_owned(), next);
        } else if let Some(span) = span {
            table.remove(key);
            let start = text[..span.start].rfind('\n').map_or(0, |p| p + 1);
            edits.push((start..span.end, String::new()));
        }
    }
    if let Some(keys) = keys {
        let span = keys.span();
        if text[span.clone()].starts_with('{') {
            // Inline tables occupy a single value, including the braces.
            edits = vec![(span, toml::Value::Table(table.clone()).to_string())];
        } else if !additions.is_empty() {
            let header = &text[span.start..];
            let at = header.find('\n').map_or(text.len(), |n| span.start + n + 1);
            if !text[..at].ends_with('\n') {
                additions.insert_str(0, newline);
            }
            edits.push((at..at, additions));
        }
    } else {
        edits.push((
            text.len()..text.len(),
            format!("{newline}[keys]{newline}{additions}"),
        ));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let mut result = text.to_owned();
    for (range, value) in edits {
        result.replace_range(range, &value);
    }
    anyhow::ensure!(
        toml::from_str::<toml::Table>(&result)? == expected,
        "cannot preserve configuration layout"
    );
    toml::from_str::<Config>(&result)?.validate()?;
    Ok(result)
}

fn write_atomic(path: &Path, body: &str, original: Option<&str>) -> Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let (tmp, mut file) = loop {
        let n = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("toml.{}.{n}.tmp", std::process::id()));
        match options.open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let result = (|| {
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if original.is_some() {
            if Some(std::fs::read_to_string(path)?.as_str()) != original {
                anyhow::bail!("configuration changed during save");
            }
            std::fs::rename(&tmp, path)?;
        } else {
            // Publish without replacing a concurrently created configuration.
            std::fs::hard_link(&tmp, path)?;
            std::fs::remove_file(&tmp)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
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
    fn validates_timing_at_load_and_preserves_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("suzu.toml");
        for text in [
            "sample_ms=10000",
            "sample_ms=30000",
            "[ttl_secs]\n'sys.disk'=1",
            "[alerts]\ncpu_warn=5\nhysteresis=5",
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(Config::load(Some(&path)).is_err());
        }
        std::fs::write(&path, "[keys]\n'cfg.quiet'='1' # retain\n").unwrap();
        let (mut cfg, _) = Config::load(Some(&path)).unwrap();
        let store = crate::snapshot::SnapshotStore::new(
            "host".into(),
            cfg.ttl_secs.clone(),
            cfg.overlay_duration(),
            &cfg.keys,
        );
        let manual = "auto_update=false # manual policy\nignored_ports=['A']\n[unknown]\nfoo=44\n[keys]\n'cfg.quiet'='1' # retain\n";
        std::fs::write(&path, manual).unwrap();
        for v in [Some("1"), Some("0"), None] {
            assert!(matches!(
                cfg.commit(&store, Some(&path), &[("@Unit.1/cfg.quiet", v)])
                    .unwrap(),
                SaveOutcome::Saved
            ));
            assert_eq!(
                store.current().resolved_for_device("Unit.1")["cfg.quiet"],
                v.unwrap_or("1")
            );
        }
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(
            body.contains("# manual policy")
                && body.contains("# retain")
                && body.contains("foo=44")
        );
        let (read, _) = Config::load(Some(&path)).unwrap();
        assert!(!read.auto_update && read.ignored_ports == ["A"]);
        assert!(!read.keys.contains_key("@Unit.1/cfg.quiet"));
        std::fs::write(&path, manual.replace("'1'", "'0'")).unwrap();
        assert!(matches!(
            cfg.commit(&store, Some(&path), &[("cfg.quiet", Some("1"))])
                .unwrap(),
            SaveOutcome::Failed(_)
        ));
        assert_eq!(Config::load(Some(&path)).unwrap().0.keys["cfg.quiet"], "0");
    }

    #[test]
    fn vanished_configuration_is_never_recreated_by_a_patch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("suzu.toml");
        for existing in [true, false] {
            if existing {
                std::fs::write(&path, "auto_update=false\nignored_ports=['A']\n").unwrap();
            }
            let (mut cfg, _) = Config::load(Some(&path)).unwrap();
            let store = crate::snapshot::SnapshotStore::new(
                "host".into(),
                cfg.ttl_secs.clone(),
                cfg.overlay_duration(),
                &cfg.keys,
            );
            if !existing {
                assert!(matches!(
                    cfg.commit(&store, Some(&path), &[("cfg.face", Some("slate"))])
                        .unwrap(),
                    SaveOutcome::Saved
                ));
            }
            std::fs::remove_file(&path).unwrap();
            assert!(matches!(
                cfg.commit(&store, Some(&path), &[("@chip/cfg.quiet", Some("1"))])
                    .unwrap(),
                SaveOutcome::Failed(_)
            ));
            assert!(!path.exists());
            assert_eq!(store.current().metrics["@chip/cfg.quiet"], "1");
        }
    }

    #[test]
    fn patches_preserve_comments_and_surrounding_tables() {
        for original in [
            "[keys] # keep\r\n'cfg.face'='old'\r\n[other]\r\nitem=2\r\n",
            "keys = {'cfg.face'='old'} # keep\n[other]\nitem=2\n",
        ] {
            let cfg: Config = toml::from_str(original).unwrap();
            let next = patch_preferences(
                original,
                &cfg.keys,
                &[("cfg.quiet", Some("1")), ("cfg.face", None)],
            )
            .unwrap();
            assert!(next.contains("# keep") && next.contains("item=2"));
            assert!(!next.contains("cfg.face"));
        }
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
    #[test]
    fn stale_siblings_and_external_edits_survive_save() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.toml");
        for n in 0..16 {
            std::fs::write(
                path.with_extension(format!("toml.{}.{n}.tmp", std::process::id())),
                "foreign",
            )
            .unwrap();
        }
        write_atomic(&path, "first", None).unwrap();
        std::fs::write(&path, "edited").unwrap();
        assert!(write_atomic(&path, "second", Some("first")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 17);
    }
}
