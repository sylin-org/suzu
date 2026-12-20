//! Embedded `boards.toml` manifest and capability resolution.

use serde::{Deserialize, Serialize};

const EMBEDDED_MANIFEST: &str = include_str!(concat!(env!("OUT_DIR"), "/boards.toml"));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub want: Vec<String>,
    pub hz: u16,
    pub max_line: usize,
    pub faces: Vec<String>,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            want: vec!["host.".into(), "sys.".into(), "cfg.".into()],
            hz: 2,
            max_line: 128,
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
    pub faces: Vec<String>,
}

impl BoardSpec {
    pub fn default_capabilities(&self) -> Capabilities {
        Capabilities {
            want: self.default_want.clone(),
            hz: self.default_hz.max(1),
            max_line: self.default_max.max(32),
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

#[derive(Debug, Clone)]
pub struct BoardManifest {
    boards: Vec<BoardSpec>,
}

impl BoardManifest {
    pub fn embedded() -> Self {
        Self::parse(EMBEDDED_MANIFEST).expect("embedded boards.toml must be valid")
    }

    pub fn parse(raw: &str) -> Result<Self, toml::de::Error> {
        let parsed: RawManifest = toml::from_str(raw)?;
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
        assert_eq!(caps.want, vec!["host.", "sys.", "progress.", "cfg."]);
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
}
