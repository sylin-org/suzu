//! Embedded `devices/*/board.toml` manifest, runtime `devices/` overlays, and capability resolution.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const EMBEDDED_MANIFEST: &str = include_str!(concat!(env!("OUT_DIR"), "/embedded_boards.toml"));

pub const DEFAULT_MAX_ENTRIES: usize = 16;
pub const DEFAULT_MAX_KEY: usize = 32;
pub const DEFAULT_MAX_VAL: usize = 64;

fn default_max_entries() -> usize {
    DEFAULT_MAX_ENTRIES
}
fn default_max_key() -> usize {
    DEFAULT_MAX_KEY
}
fn default_max_val() -> usize {
    DEFAULT_MAX_VAL
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub counted: bool,
    #[serde(default)]
    pub evtms: bool,
    pub want: Vec<String>,
    pub hz: u16,
    pub max_line: usize,
    #[serde(default = "default_max_entries")]
    pub max_entries: usize,
    #[serde(default = "default_max_key")]
    pub max_key: usize,
    #[serde(default = "default_max_val")]
    pub max_val: usize,
    pub faces: Vec<String>,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            counted: false,
            evtms: false,
            want: vec!["host.".into(), "sys.".into(), "cfg.".into()],
            hz: 2,
            max_line: 128,
            max_entries: DEFAULT_MAX_ENTRIES,
            max_key: DEFAULT_MAX_KEY,
            max_val: DEFAULT_MAX_VAL,
            faces: vec!["default".into()],
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BoardSpec {
    pub id: String,
    pub name: String,
    pub vid_pid: Vec<String>,
    pub flash_method: String,
    pub chip_magic: Option<String>,
    pub uf2_board_id: Option<String>,
    #[serde(default)]
    pub flash_offset: Option<String>,
    #[serde(default)]
    pub spi_attach: bool,
    #[serde(default)]
    pub erase_workaround: bool,
    #[serde(default)]
    pub post_reset_ms: Option<u64>,
    pub firmware: String,
    pub firmware_version: String,
    pub default_want: Vec<String>,
    pub default_hz: u16,
    pub default_max: usize,
    #[serde(default)]
    pub default_max_entries: Option<usize>,
    #[serde(default)]
    pub default_max_key: Option<usize>,
    #[serde(default)]
    pub default_max_val: Option<usize>,
    pub faces: Vec<String>,
    /// Directory this board spec was overlaid from at runtime (`None` for compiled-in boards).
    #[serde(skip)]
    pub source_dir: Option<PathBuf>,
}

impl BoardSpec {
    pub(super) fn automatic_eligible(&self, current: &str) -> bool {
        self.flash_method == "esp-slip" && semver_is_older(current, &self.firmware_version)
    }
    pub fn default_capabilities(&self) -> Capabilities {
        Capabilities {
            counted: false,
            evtms: false,
            want: self.default_want.clone(),
            hz: self.default_hz.max(1),
            max_line: self.default_max.max(32),
            max_entries: self
                .default_max_entries
                .unwrap_or(DEFAULT_MAX_ENTRIES)
                .clamp(1, 64),
            max_key: self.default_max_key.unwrap_or(DEFAULT_MAX_KEY).clamp(8, 64),
            max_val: self
                .default_max_val
                .unwrap_or(DEFAULT_MAX_VAL)
                .clamp(16, 256),
            faces: self.faces.clone(),
        }
    }

    pub fn matches_vid_pid(&self, vid: u16, pid: u16) -> bool {
        self.vid_pid
            .iter()
            .any(|pat| match_vid_pid_pattern(pat, vid, pid))
    }

    /// Effective post-reset delay in milliseconds (defaults to `300`).
    pub fn post_reset_delay_ms(&self) -> u64 {
        self.post_reset_ms.unwrap_or(300)
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RawManifest {
    board: Vec<BoardSpec>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum OverlayFile {
    Multi(RawManifest),
    Single(Box<BoardSpec>),
}

#[derive(Debug, Clone)]
pub struct BoardManifest {
    boards: Vec<BoardSpec>,
}

impl BoardManifest {
    pub fn embedded() -> Self {
        let manifest =
            Self::parse(EMBEDDED_MANIFEST).expect("embedded devices/*/board.toml must be valid");
        for board in manifest.boards() {
            assert!(
                super::flash::embedded_firmware_bytes(&board.id, &board.firmware)
                    .is_some_and(|b| !b.is_empty()),
                "missing embedded image for {}",
                board.id
            );
        }
        manifest
    }

    /// Standard runtime overlay directories searched in ascending precedence order
    /// (later entries override earlier ones on matching board `id`):
    ///
    /// 1. `/etc/suzu/devices` (Linux/Unix system-wide FHS install)
    /// 2. `<exe_dir>/devices` (portable / Windows / `/opt/suzu` — lives right beside the binary;
    ///    omitted when the binary sits in a shared Unix system bin dir like `/usr/local/bin`)
    /// 3. User config fallback (`~/.config/suzu/devices` on Unix, `%APPDATA%\suzu\devices` on Windows)
    pub fn default_overlay_dirs() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        #[cfg(unix)]
        {
            dirs.push(PathBuf::from("/etc/suzu/devices"));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent()
            && !is_shared_unix_bin_dir(exe_dir)
        {
            dirs.push(exe_dir.join("devices"));
        }
        #[cfg(unix)]
        {
            if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(xdg).join("suzu").join("devices"));
            } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
                dirs.push(
                    PathBuf::from(home)
                        .join(".config")
                        .join("suzu")
                        .join("devices"),
                );
            }
        }
        #[cfg(windows)]
        {
            if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(appdata).join("suzu").join("devices"));
            }
        }
        dirs
    }

    /// Load compiled-in boards, then overlay standard `devices/` directories plus
    /// any explicit `extra_dirs` (e.g. from `--devices-dir` or `suzu.toml`).
    pub fn load_with_overlays(extra_dirs: &[PathBuf]) -> Self {
        let mut dirs = Self::default_overlay_dirs();
        dirs.extend(extra_dirs.iter().cloned());
        Self::embedded().with_overlay_dirs(&dirs)
    }

    /// Apply overlay board manifests from `dirs` in order on top of `self`.
    ///
    /// Each directory may contain per-board folders (`<dir>/<id>/board.toml`)
    /// and/or flat `.toml` files (`<dir>/*.toml`). Matching `id` replaces the
    /// existing entry; new `id` appends. Invalid files warn to stderr and are skipped.
    pub fn with_overlay_dirs(mut self, dirs: &[PathBuf]) -> Self {
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            let Ok(read_dir) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut entries: Vec<PathBuf> = read_dir
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .collect();
            entries.sort();

            for path in entries {
                let (toml_path, source_dir) = if path.is_dir() {
                    let candidate = path.join("board.toml");
                    if !candidate.is_file() {
                        continue;
                    }
                    (candidate, path)
                } else if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                    (path, dir.clone())
                } else {
                    continue;
                };

                match parse_overlay_file(&toml_path, &source_dir, source_dir != *dir) {
                    Ok(specs) => {
                        for spec in specs {
                            let nested = toml_path.file_name().is_some_and(|n| n == "board.toml")
                                && source_dir != *dir;
                            if nested
                                && source_dir.file_name().is_none_or(|n| n != spec.id.as_str())
                            {
                                self.boards
                                    .retain(|s| s.id != spec.id && !source_dir.ends_with(&s.id));
                                eprintln!(
                                    "suzu: quarantined {} (folder does not match {})",
                                    toml_path.display(),
                                    spec.id
                                );
                            } else if let Err(err) =
                                super::validate::validate_spec(&spec).and_then(|()| {
                                    super::update::prepare(&spec, None, None)
                                        .map(|_| ())
                                        .map_err(|e| e.to_string())
                                })
                            {
                                self.boards.retain(|s| s.id != spec.id);
                                eprintln!("suzu: quarantined {}: {err}", spec.id);
                            } else {
                                self.upsert(spec);
                            }
                        }
                    }
                    Err(err) => {
                        // A malformed override must not expose an older selection for flashing.
                        let stem = if source_dir == *dir {
                            toml_path.file_stem()
                        } else {
                            source_dir.file_name()
                        };
                        let parsed = std::fs::read_to_string(&toml_path)
                            .ok()
                            .and_then(|s| toml::from_str::<toml::Value>(&s).ok());
                        self.boards.retain(|s| {
                            let same = |t: &toml::Value| {
                                t.get("id").and_then(toml::Value::as_str) == Some(&s.id)
                            };
                            stem.is_none_or(|n| n != s.id.as_str())
                                && !parsed.as_ref().is_some_and(|t| {
                                    same(t)
                                        || t.get("board")
                                            .and_then(toml::Value::as_array)
                                            .is_some_and(|list| list.iter().any(same))
                                })
                        });
                        eprintln!(
                            "suzu: quarantining invalid board overlay '{}': {err}",
                            toml_path.display()
                        );
                    }
                }
            }
        }
        self
    }

    fn upsert(&mut self, spec: BoardSpec) {
        if let Some(existing) = self.boards.iter_mut().find(|b| b.id == spec.id) {
            *existing = spec;
        } else {
            self.boards.push(spec);
        }
    }

    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        let parsed: RawManifest = toml::from_str(raw)?;
        let mut ids = std::collections::BTreeSet::new();
        for spec in &parsed.board {
            super::validate::validate_spec(spec).map_err(anyhow::Error::msg)?;
            anyhow::ensure!(ids.insert(&spec.id), "duplicate board ID {}", spec.id);
        }
        Ok(Self {
            boards: parsed.board,
        })
    }

    pub fn boards(&self) -> &[BoardSpec] {
        &self.boards
    }

    pub fn by_id(&self, id: &str) -> Option<&BoardSpec> {
        self.boards.iter().find(|b| b.id == id)
    }

    pub fn matching_usb(&self, vid: u16, pid: u16) -> Vec<&BoardSpec> {
        self.boards
            .iter()
            .filter(|b| b.matches_vid_pid(vid, pid))
            .collect()
    }

    /// Resolve all manifest boards matching a ROM `chip_magic` silicon identity.
    pub fn by_chip_magic(&self, chip_magic: u32) -> Vec<&BoardSpec> {
        self.boards
            .iter()
            .filter(|b| {
                b.chip_magic.as_deref().and_then(|s| parse_hex_u32(s).ok()) == Some(chip_magic)
            })
            .collect()
    }

    pub fn resolve_peer(&self, hi: &super::protocol::HiMessage) -> Capabilities {
        let mut caps = self.resolve_capabilities(
            &hi.board,
            hi.hz,
            hi.max_line,
            hi.want.as_deref(),
            hi.faces.as_deref(),
        );
        // Generic presentation defaults are not evidence of a legacy peer's faces.
        if hi.faces.is_none() && self.by_id(&hi.board).is_none() {
            caps.faces.clear();
        }
        caps.max_entries = hi.entries.unwrap_or(caps.max_entries);
        caps.max_key = hi.key.unwrap_or(caps.max_key);
        caps.max_val = hi.val.unwrap_or(caps.max_val);
        caps.counted = hi.counted;
        caps.evtms = hi.evtms;
        caps
    }
    pub(crate) fn simulated(spec: &BoardSpec) -> Self {
        Self {
            boards: vec![spec.clone()],
        }
    }

    /// Resolve effective capabilities: manifest defaults first, overridden by
    /// any values explicitly reported by the device in its `hi` handshake.
    pub fn resolve_capabilities(
        &self,
        board_id: &str,
        hz_override: Option<u16>,
        max_override: Option<usize>,
        want_override: Option<&[String]>,
        faces_override: Option<&[String]>,
    ) -> Capabilities {
        let mut caps = self
            .by_id(board_id)
            .map(BoardSpec::default_capabilities)
            .unwrap_or_default();
        if let Some(hz) = hz_override {
            caps.hz = hz.clamp(1, 60);
        }
        if let Some(max) = max_override {
            caps.max_line = max.clamp(32, 1024);
        }
        if let Some(want) = want_override {
            caps.want = want.to_vec();
        }
        if let Some(faces) = faces_override {
            caps.faces = faces.to_vec();
        }
        caps
    }
}

/// Parse a `major.minor.patch` semver string, ignoring optional leading `v` or `-prerelease`/`+build`.
fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    let no_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = no_v.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns `true` strictly when `current < target` by numeric `major.minor.patch` comparison.
/// Unparseable versions and newer dev builds return `false` so devices are never downgraded.
pub fn semver_is_older(current: &str, target: &str) -> bool {
    match (parse_semver(current), parse_semver(target)) {
        (Some(cur), Some(tgt)) => cur < tgt,
        _ => false,
    }
}

/// Parse a `0x`-prefixed or bare hex `u32` string from `boards.toml`.
pub(crate) fn parse_hex_u32(hex_str: &str) -> Result<u32, String> {
    let trimmed = hex_str.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() {
        return Err("empty hex value".to_string());
    }
    u32::from_str_radix(hex, 16).map_err(|e| format!("invalid hex value '{hex_str}': {e}"))
}

fn is_shared_unix_bin_dir(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        matches!(
            dir.to_str(),
            Some(
                "/bin" | "/sbin" | "/usr/bin" | "/usr/sbin" | "/usr/local/bin" | "/usr/local/sbin"
            )
        )
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        false
    }
}

fn parse_overlay_file(
    path: &Path,
    source_dir: &Path,
    nested: bool,
) -> Result<Vec<BoardSpec>, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("read error: {e}"))?;
    let mut specs = match toml::from_str::<OverlayFile>(&raw) {
        Ok(OverlayFile::Multi(_)) if nested => {
            return Err("nested board.toml requires a single board table".into());
        }
        Ok(OverlayFile::Multi(m)) => m.board,
        Ok(OverlayFile::Single(spec)) => vec![*spec],
        Err(e) => return Err(format!("TOML parse error: {e}")),
    };
    let mut ids = std::collections::BTreeSet::new();
    for spec in &mut specs {
        if !ids.insert(&spec.id) {
            return Err(format!("duplicate board ID {}", spec.id));
        }
        if spec.id.trim().is_empty() {
            return Err("board `id` cannot be empty".into());
        }
        spec.source_dir = Some(source_dir.to_path_buf());
    }
    Ok(specs)
}

fn match_vid_pid_pattern(pattern: &str, vid: u16, pid: u16) -> bool {
    let Some((v_str, p_str)) = pattern.split_once(':') else {
        return false;
    };
    let Ok(expected_vid) = u16::from_str_radix(v_str, 16) else {
        return false;
    };
    if vid != expected_vid {
        return false;
    }
    if p_str == "*" {
        return true;
    }
    u16::from_str_radix(p_str, 16).is_ok_and(|expected_pid| pid == expected_pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_manifest_loads_and_matches_usb() {
        let m = BoardManifest::embedded();
        assert_eq!(m.boards().len(), 3);
        let esp8266 = m.by_id("esp8266-oled").unwrap();
        assert!(esp8266.matches_vid_pid(0x1a86, 0x7523));
        assert!(!esp8266.matches_vid_pid(0x2e8a, 0x000a));

        let rp = m.matching_usb(0x2e8a, 0x000a);
        assert_eq!(rp.len(), 1);
        assert_eq!(rp[0].id, "rp2040-matrix");
    }

    #[test]
    fn hi_overrides_win_over_manifest_defaults() {
        let m = BoardManifest::embedded();
        let caps = m.resolve_capabilities(
            "esp8266-oled",
            Some(8),
            Some(256),
            None,
            Some(&["slate".into(), "minimal".into()]),
        );
        assert_eq!(caps.hz, 8);
        assert_eq!(caps.max_line, 256);
        assert_eq!(
            caps.want,
            vec!["host.", "sys.", "progress.", "badge.", "cfg."]
        );
        assert_eq!(caps.faces, vec!["slate", "minimal"]);
    }

    #[test]
    fn by_chip_magic_resolves_esp8266_and_esp32_with_manifest_flash_params() {
        let m = BoardManifest::embedded();

        let esp8266 = m.by_chip_magic(0xfff0_c101);
        assert_eq!(esp8266.len(), 1);
        assert_eq!(esp8266[0].id, "esp8266-oled");
        assert_eq!(esp8266[0].flash_method, "esp-slip");
        assert_eq!(esp8266[0].flash_offset.as_deref(), Some("0x0"));
        assert!(!esp8266[0].spi_attach);
        assert!(esp8266[0].erase_workaround);
        assert_eq!(esp8266[0].post_reset_delay_ms(), 200);

        let esp32 = m.by_chip_magic(0x00f0_1d83);
        assert_eq!(esp32.len(), 1);
        assert_eq!(esp32[0].id, "esp32-tdisplay");
        assert_eq!(esp32[0].flash_method, "esp-slip");
        assert_eq!(esp32[0].flash_offset.as_deref(), Some("0x1000"));
        assert!(esp32[0].spi_attach);
        assert!(!esp32[0].erase_workaround);
        assert_eq!(esp32[0].post_reset_delay_ms(), 300);

        assert!(m.by_chip_magic(0xDEAD_BEEF).is_empty());

        let rp = m.by_id("rp2040-matrix").unwrap();
        assert_eq!(rp.flash_method, "rp2040-uf2");
        assert_eq!(rp.uf2_board_id.as_deref(), Some("RPI-RP2"));
        assert_eq!(rp.post_reset_delay_ms(), 300);
    }

    #[test]
    fn semver_is_older_compares_strictly_without_downgrading() {
        assert!(semver_is_older("0.0.9", "0.1.0"));
        assert!(semver_is_older("v0.0.9", "0.1.0"));
        assert!(semver_is_older("0.1.0", "0.2.0"));
        assert!(semver_is_older("0.1.0", "1.0.0"));
        assert!(semver_is_older("0.0.9-rc1", "v0.1.0"));

        assert!(!semver_is_older("0.1.0", "0.1.0"));
        assert!(!semver_is_older("v0.1.0", "0.1.0"));
        assert!(!semver_is_older("0.1.0-dev", "0.1.0"));
        assert!(!semver_is_older("0.1.1", "0.1.0"));
        assert!(!semver_is_older("0.2.0-dev", "0.1.0"));
        assert!(!semver_is_older("1.0.0", "0.9.9"));
        assert!(!semver_is_older("dev", "0.1.0"));
        assert!(!semver_is_older("0.1.0", "dev"));
        assert!(!semver_is_older("0.1", "0.1.0"));
    }

    #[test]
    fn runtime_overlay_adds_new_board_overrides_builtin_and_skips_invalid() {
        let tmp = tempfile::tempdir().unwrap();
        let custom_dir = tmp.path().join("esp32s3-amoled");
        std::fs::create_dir_all(&custom_dir).unwrap();
        std::fs::write(
            custom_dir.join("board.toml"),
            r#"
id = "esp32s3-amoled"
name = "Custom ESP32-S3 AMOLED"
vid_pid = ["303a:1001"]
flash_method = "esp-slip"
chip_magic = "0x000007c6"
flash_offset = "0x0"
spi_attach = true
firmware = "esp32s3-amoled.bin"
firmware_version = "0.1.0"
default_want = ["host.", "sys.", "cfg."]
default_hz = 10
default_max = 256
faces = ["amoled"]
"#,
        )
        .unwrap();

        let override_dir = tmp.path().join("esp8266-oled");
        std::fs::create_dir_all(&override_dir).unwrap();
        std::fs::write(
            override_dir.join("board.toml"),
            r#"
id = "esp8266-oled"
name = "ESP8266 Custom Face"
vid_pid = ["1a86:7523"]
flash_method = "esp-slip"
chip_magic = "0xfff0c101"
flash_offset = "0x0"
erase_workaround = true
firmware = "custom-oled.bin"
firmware_version = "0.9.0"
default_want = ["host.", "sys."]
default_hz = 4
default_max = 128
faces = ["custom"]
"#,
        )
        .unwrap();

        let mut image = vec![0u8; 4096];
        image[..2].copy_from_slice(&[0xe9, 1]);
        image[12] = 2;
        image[28..32].copy_from_slice(&4063u32.to_le_bytes());
        image[4095] = 0xef;
        std::fs::write(custom_dir.join("esp32s3-amoled.bin"), image).unwrap();
        std::fs::write(
            override_dir.join("custom-oled.bin"),
            crate::device::flash::embedded_firmware_bytes("esp8266-oled", "esp8266-oled.bin")
                .unwrap(),
        )
        .unwrap();
        // Malformed TOML must be skipped cleanly.
        std::fs::write(tmp.path().join("broken.toml"), "not = [valid toml").unwrap();

        let manifest = BoardManifest::embedded().with_overlay_dirs(&[tmp.path().to_path_buf()]);
        assert_eq!(manifest.boards().len(), 4);

        let custom = manifest.by_id("esp32s3-amoled").unwrap();
        assert_eq!(custom.name, "Custom ESP32-S3 AMOLED");
        assert_eq!(custom.source_dir.as_deref(), Some(custom_dir.as_path()));
        assert!(custom.matches_vid_pid(0x303a, 0x1001));

        let overridden = manifest.by_id("esp8266-oled").unwrap();
        assert_eq!(overridden.firmware_version, "0.9.0");
        assert_eq!(overridden.firmware, "custom-oled.bin");
        assert_eq!(
            overridden.source_dir.as_deref(),
            Some(override_dir.as_path())
        );

        // Unrelated built-in boards remain intact.
        assert!(
            manifest
                .by_id("rp2040-matrix")
                .unwrap()
                .source_dir
                .is_none()
        );
    }
    #[test]
    fn nested_overlays_require_a_single_table_valid_version_and_image() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("esp8266-oled");
        std::fs::create_dir(&folder).unwrap();
        let mut spec = BoardManifest::embedded()
            .by_id("esp8266-oled")
            .unwrap()
            .clone();
        let valid = toml::to_string(&spec).unwrap();
        let rejected = |text: &str| {
            std::fs::write(folder.join("board.toml"), text).unwrap();
            assert!(
                BoardManifest::embedded()
                    .with_overlay_dirs(&[tmp.path().into()])
                    .by_id("esp8266-oled")
                    .is_none()
            );
        };
        rejected(&valid);
        std::fs::write(
            folder.join(&spec.firmware),
            crate::device::flash::embedded_firmware_bytes(&spec.id, &spec.firmware).unwrap(),
        )
        .unwrap();
        rejected(&format!("[[board]]\n{valid}"));
        spec.firmware_version = "+1.2.3".into();
        rejected(&toml::to_string(&spec).unwrap());
    }

    #[test]
    fn invalid_override_cannot_reveal_embedded_image() {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = BoardManifest::embedded()
            .by_id("esp8266-oled")
            .unwrap()
            .clone();
        spec.firmware_version = "v0.1.8-beta".into();
        spec.default_hz = 99;
        let path = dir.path().join("flat.toml");
        std::fs::write(&path, toml::to_string(&spec).unwrap()).unwrap();
        let load = || BoardManifest::embedded().with_overlay_dirs(&[dir.path().to_owned()]);
        assert!(load().by_id(&spec.id).is_none());
        spec.firmware_version = "0.1.9".into();
        spec.default_hz = 5;
        std::fs::write(
            &path,
            format!("[[board]]\n{}", toml::to_string(&spec).unwrap()),
        )
        .unwrap();
        std::fs::write(
            dir.path().join(&spec.firmware),
            crate::device::flash::embedded_firmware_bytes(&spec.id, &spec.firmware).unwrap(),
        )
        .unwrap();
        assert_eq!(load().by_id(&spec.id).unwrap().default_hz, 5);
        let duplicate = std::fs::read_to_string(&path).unwrap().repeat(2);
        std::fs::write(&path, duplicate).unwrap();
        assert!(load().by_id(&spec.id).is_none());
        assert!(
            super::super::flash::embedded_firmware_bytes("esp32-tdisplay", &spec.firmware)
                .is_none()
        );
    }
}
