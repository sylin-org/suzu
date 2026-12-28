//! Silicon-fingerprinted firmware flashing helpers and progress reporting.

mod esp_image;
pub mod esp_slip;
pub mod rp2040_uf2;

use std::fmt;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::device::manifest::BoardSpec;

include!(concat!(env!("OUT_DIR"), "/embedded_firmwares.rs"));

/// ESP8266 ROM `CHIP_DETECT_MAGIC_REG` (`0x4000_1000`) value.
pub const CHIP_MAGIC_ESP8266: u32 = 0xFFF0_C101;
/// ESP32 ROM `CHIP_DETECT_MAGIC_REG` (`0x4000_1000`) value.
pub const CHIP_MAGIC_ESP32: u32 = 0x00F0_1D83;
/// ESP32-S2 ROM `CHIP_DETECT_MAGIC_REG` (`0x4000_1000`) value.
pub const CHIP_MAGIC_ESP32_S2: u32 = 0x0000_07C6;

/// Identified microcontroller family from silicon registers or UF2 metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipFamily {
    Esp8266,
    Esp32,
    Esp32S2,
    Rp2040,
    Unknown(u32),
}

impl ChipFamily {
    pub fn from_magic(magic: u32) -> Self {
        match magic {
            CHIP_MAGIC_ESP8266 => Self::Esp8266,
            CHIP_MAGIC_ESP32 => Self::Esp32,
            CHIP_MAGIC_ESP32_S2 => Self::Esp32S2,
            other => Self::Unknown(other),
        }
    }
}

impl fmt::Display for ChipFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Esp8266 => write!(f, "ESP8266"),
            Self::Esp32 => write!(f, "ESP32"),
            Self::Esp32S2 => write!(f, "ESP32-S2"),
            Self::Rp2040 => write!(f, "RP2040"),
            Self::Unknown(magic) => write!(f, "ESP({magic:#010x})"),
        }
    }
}

/// Hardware identity read directly from the target silicon before touching flash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChipFingerprint {
    pub family: ChipFamily,
    pub chip_magic: u32,
    pub mac_hex: Option<String>,
}

/// Outcome of dispatching a firmware flash through [`flash_board`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashOutcome {
    EspSlip(ChipFingerprint),
    Rp2040Uf2(rp2040_uf2::Uf2VolumeInfo),
}

/// Route flashing for any manifest-declared `flash_method` (`"esp-slip"` or `"rp2040-uf2"`).
pub fn flash_board(
    port_or_vol: impl AsRef<Path>,
    spec: &BoardSpec,
    image: &[u8],
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<FlashOutcome> {
    let target = port_or_vol.as_ref();
    match spec.flash_method.as_str() {
        "esp-slip" => {
            let port_name = target
                .to_str()
                .context("serial port path is not valid UTF-8")?;
            let fp = esp_slip::flash_port(port_name, spec, image, progress)?;
            Ok(FlashOutcome::EspSlip(fp))
        }
        "rp2040-uf2" => {
            let info = rp2040_uf2::flash_volume(target, spec, image, progress)?;
            Ok(FlashOutcome::Rp2040Uf2(info))
        }
        other => bail!(
            "board '{}' ({}) has unsupported flash_method '{other}'",
            spec.id,
            spec.name
        ),
    }
}

/// Structured status updates emitted during ROM sync, verification, and flashing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashProgress {
    SyncingRom,
    Verified {
        family: ChipFamily,
        chip_magic: u32,
        mac_hex: Option<String>,
    },
    ErasingAndWriting {
        total_bytes: usize,
    },
    WritingBlock {
        written_blocks: u32,
        total_blocks: u32,
    },
    ResettingBoard,
}

impl fmt::Display for FlashProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SyncingRom => write!(f, "Syncing ROM..."),
            Self::Verified {
                family,
                chip_magic,
                mac_hex: Some(mac),
            } => write!(f, "Verified {family} ({chip_magic:#010x}, MAC {mac})..."),
            Self::Verified {
                family,
                chip_magic,
                mac_hex: None,
            } => write!(f, "Verified {family} ({chip_magic:#010x})..."),
            Self::ErasingAndWriting { total_bytes } => {
                write!(f, "Erasing & writing {} KB...", total_bytes.div_ceil(1024))
            }
            Self::WritingBlock {
                written_blocks,
                total_blocks,
            } => write!(f, "Writing block {written_blocks}/{total_blocks}..."),
            Self::ResettingBoard => write!(f, "Resetting board..."),
        }
    }
}

/// Default stderr progress printer for CLI flashing operations.
pub fn print_stderr_progress(progress: FlashProgress) {
    match progress {
        FlashProgress::WritingBlock {
            written_blocks,
            total_blocks,
        } => {
            if written_blocks == total_blocks {
                eprintln!("\rWriting block {written_blocks}/{total_blocks}... done.");
            } else if written_blocks == 1 || written_blocks.is_multiple_of(8) {
                eprint!("\rWriting block {written_blocks}/{total_blocks}...");
                let _ = std::io::stderr().flush();
            }
        }
        other => eprintln!("{other}"),
    }
}

/// Parse a `0x`-prefixed or bare hex chip magic string from `boards.toml`.
pub fn parse_chip_magic(hex_str: &str) -> Result<u32> {
    crate::device::manifest::parse_hex_u32(hex_str)
        .map_err(|e| anyhow::anyhow!("invalid chip_magic '{hex_str}': {e}"))
}

/// Mandatory safety gate: verify detected silicon matches `spec.chip_magic`
/// before any erase or write command is sent.
pub fn verify_fingerprint(spec: &BoardSpec, fp: &ChipFingerprint) -> Result<()> {
    let Some(expected_str) = spec.chip_magic.as_deref() else {
        bail!(
            "board '{}' ({}) does not define a ROM chip_magic (flash_method: '{}') — cannot verify ESP silicon",
            spec.id,
            spec.name,
            spec.flash_method
        );
    };
    let expected = parse_chip_magic(expected_str)?;
    if fp.chip_magic != expected {
        let expected_family = ChipFamily::from_magic(expected);
        bail!(
            "silicon mismatch for board '{}' ({}): expected {} ({expected:#010x}), detected {} ({:#010x}) — aborting before erasing any flash",
            spec.id,
            spec.name,
            expected_family,
            fp.family,
            fp.chip_magic
        );
    }
    Ok(())
}

pub(super) fn validate_filename(spec: &BoardSpec) -> Result<()> {
    for part in [&spec.firmware, &spec.id] {
        if part.is_empty() || part == "." || part == ".." || part.contains(['/', '\\', ':']) {
            bail!("unsafe firmware path component {part:?}");
        }
    }
    Ok(())
}

/// Load firmware binary bytes in precedence order:
/// 1. Explicit `--firmware-dir` (`<dir>/<firmware>` or `<dir>/<id>/<firmware>`).
/// 2. Board's runtime overlay folder (`spec.source_dir`, for drop-in `devices/` packs).
/// 3. Compiled-in embedded firmware bytes.
pub fn load_firmware_bytes(spec: &BoardSpec, firmware_dir: Option<&Path>) -> Result<Vec<u8>> {
    validate_filename(spec)?;
    let path = match firmware_dir {
        Some(dir) => {
            let direct = dir.join(&spec.firmware);
            if direct.is_file() {
                direct
            } else {
                let nested = dir.join(&spec.id).join(&spec.firmware);
                if nested.is_file() { nested } else { direct }
            }
        }
        None => {
            if let Some(src_dir) = spec.source_dir.as_deref() {
                let overlay_fw = src_dir.join(&spec.firmware);
                if overlay_fw.is_file() {
                    let bytes = std::fs::read(&overlay_fw).with_context(|| {
                        format!(
                            "failed to read overlaid firmware image '{}'",
                            overlay_fw.display()
                        )
                    })?;
                    if bytes.is_empty() {
                        bail!("firmware image '{}' is empty", overlay_fw.display());
                    }
                    return Ok(bytes);
                }
                bail!(
                    "missing image for overlay board {} at {}",
                    spec.id,
                    overlay_fw.display()
                );
            }
            if let Some(embedded) = embedded_firmware_bytes(&spec.id, &spec.firmware) {
                if embedded.is_empty() {
                    bail!(
                        "embedded firmware image '{}' for board '{}' is empty",
                        spec.firmware,
                        spec.id
                    );
                }
                return Ok(embedded.to_vec());
            }
            bail!(
                "missing embedded firmware for {}: {}",
                spec.id,
                spec.firmware
            )
        }
    };
    if !path.exists() {
        bail!(
            "firmware file '{}' not found for board '{}' (checked '{}'). Place it alongside board.toml in devices/{}/ or pass --firmware-dir <DIR>.",
            spec.firmware,
            spec.id,
            path.display(),
            spec.id,
        );
    }
    let bytes = std::fs::read(&path)
        .with_context(|| format!("failed to read firmware image '{}'", path.display()))?;
    if bytes.is_empty() {
        bail!("firmware image '{}' is empty", path.display());
    }
    Ok(bytes)
}

/// Compute lowercase hex SHA-256 digest of a firmware image.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::manifest::BoardManifest;

    #[test]
    fn parses_chip_magic_with_or_without_prefix() {
        assert_eq!(parse_chip_magic("0xfff0c101").unwrap(), CHIP_MAGIC_ESP8266);
        assert_eq!(parse_chip_magic("0X00F01D83").unwrap(), CHIP_MAGIC_ESP32);
        assert_eq!(parse_chip_magic("fff0c101").unwrap(), CHIP_MAGIC_ESP8266);
        assert!(parse_chip_magic("").is_err());
        assert!(parse_chip_magic("0xzzzz").is_err());
    }

    #[test]
    fn verify_fingerprint_rejects_mismatched_silicon() {
        let manifest = BoardManifest::embedded();
        let esp8266 = manifest.by_id("esp8266-oled").unwrap();
        let esp32_fp = ChipFingerprint {
            family: ChipFamily::Esp32,
            chip_magic: CHIP_MAGIC_ESP32,
            mac_hex: None,
        };
        let err = verify_fingerprint(esp8266, &esp32_fp).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("silicon mismatch"));
        assert!(msg.contains("ESP8266"));
        assert!(msg.contains("ESP32"));
        assert!(msg.contains("aborting before erasing any flash"));

        let esp8266_fp = ChipFingerprint {
            family: ChipFamily::Esp8266,
            chip_magic: CHIP_MAGIC_ESP8266,
            mac_hex: Some("18:fe:34:aa:bb:cc".into()),
        };
        assert!(verify_fingerprint(esp8266, &esp8266_fp).is_ok());

        let rp2040 = manifest.by_id("rp2040-matrix").unwrap();
        assert!(verify_fingerprint(rp2040, &esp8266_fp).is_err());
    }

    #[test]
    fn load_firmware_bytes_reads_from_dir_and_reports_missing_helpfully() {
        let manifest = BoardManifest::embedded();
        let esp8266 = manifest.by_id("esp8266-oled").unwrap();
        let dir = tempfile::tempdir().unwrap();

        let err = load_firmware_bytes(esp8266, Some(dir.path())).unwrap_err();
        assert!(err.to_string().contains("--firmware-dir"));
        assert!(err.to_string().contains("esp8266-oled.bin"));

        let bin_path = dir.path().join("esp8266-oled.bin");
        std::fs::write(&bin_path, [0xE9, 0x01, 0x02, 0x03]).unwrap();
        let loaded = load_firmware_bytes(esp8266, Some(dir.path())).unwrap();
        assert_eq!(loaded, vec![0xE9, 0x01, 0x02, 0x03]);
        assert_eq!(sha256_hex(&loaded).len(), 64);
    }

    #[test]
    fn flash_board_routes_uf2_and_rejects_unknown_method() {
        let manifest = BoardManifest::embedded();
        let rp2040 = manifest.by_id("rp2040-matrix").unwrap();

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n",
        )
        .unwrap();

        let payload = load_firmware_bytes(rp2040, None).unwrap();
        let outcome = flash_board(dir.path(), rp2040, &payload, &mut |_| {}).unwrap();
        match outcome {
            FlashOutcome::Rp2040Uf2(info) => {
                assert_eq!(info.board_id.as_deref(), Some("RPI-RP2"));
            }
            other => panic!("expected Rp2040Uf2 outcome, got {other:?}"),
        }

        let mut bad_spec = rp2040.clone();
        bad_spec.flash_method = "bogus-method".into();
        let err = flash_board(dir.path(), &bad_spec, &payload, &mut |_| {}).unwrap_err();
        assert!(
            err.to_string()
                .contains("unsupported flash_method 'bogus-method'")
        );
    }

    #[test]
    fn embedded_firmwares_are_non_empty_and_match_expected_headers() {
        let manifest = BoardManifest::embedded();

        let esp8266 = manifest.by_id("esp8266-oled").unwrap();
        let esp8266_bytes = load_firmware_bytes(esp8266, None).unwrap();
        assert!(!esp8266_bytes.is_empty());
        assert_eq!(esp8266_bytes[0], 0xE9);

        let esp32 = manifest.by_id("esp32-tdisplay").unwrap();
        let esp32_bytes = load_firmware_bytes(esp32, None).unwrap();
        assert!(!esp32_bytes.is_empty());
        assert_eq!(esp32_bytes[0], 0xE9);

        let rp2040 = manifest.by_id("rp2040-matrix").unwrap();
        let rp2040_bytes = load_firmware_bytes(rp2040, None).unwrap();
        assert!(!rp2040_bytes.is_empty());
        assert_eq!(&rp2040_bytes[..4], b"UF2\n");
        rp2040_uf2::validate_uf2_image(&rp2040_bytes).unwrap();
    }

    #[test]
    fn load_firmware_bytes_prefers_overlay_source_dir_over_embedded() {
        let dir = tempfile::tempdir().unwrap();
        let board_dir = dir.path().join("custom-display");
        std::fs::create_dir_all(&board_dir).unwrap();
        std::fs::write(
            board_dir.join("board.toml"),
            r#"
id = "custom-display"
name = "Custom Display"
vid_pid = ["303a:1001"]
flash_method = "esp-slip"
chip_magic = "0xfff0c101"
flash_offset = "0x0"
firmware = "custom-display.bin"
firmware_version = "0.1.0"
default_want = ["host.", "sys."]
default_hz = 4
default_max = 128
faces = ["default"]
"#,
        )
        .unwrap();
        let image = embedded_firmware_bytes("esp8266-oled", "esp8266-oled.bin").unwrap();
        std::fs::write(board_dir.join("custom-display.bin"), image).unwrap();

        let manifest = BoardManifest::embedded().with_overlay_dirs(&[dir.path().to_path_buf()]);
        let spec = manifest.by_id("custom-display").unwrap();
        let bytes = load_firmware_bytes(spec, None).unwrap();
        assert!(bytes == image);
    }
}
