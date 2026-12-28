//! Offline board-pack validator (`suzu validate <path>`).
//!
//! Verifies `board.toml` syntax, capability bounds, firmware binary presence
//! and format magic headers, overlay loadability, and optional firmware source
//! version agreement — without touching any serial port or USB hardware.

use std::path::{Path, PathBuf};

use crate::device::flash::rp2040_uf2::validate_uf2_image;
use crate::device::manifest::{BoardManifest, BoardSpec};

#[derive(Debug, Clone, Default)]
pub struct BoardValidationReport {
    pub board_dir: PathBuf,
    pub spec: Option<BoardSpec>,
    pub board_id: Option<String>,
    pub firmware_version: Option<String>,
    pub checks: Vec<String>,
    pub errors: Vec<String>,
}

impl BoardValidationReport {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Validate either a single board pack directory (containing `board.toml`) or a
/// parent directory containing one or more `<board-id>/board.toml` subdirectories.
pub fn validate_path(
    target: &Path,
    firmware_src_root: Option<&Path>,
) -> Vec<BoardValidationReport> {
    if target.join("board.toml").is_file() {
        return vec![validate_board_dir(target, firmware_src_root)];
    }

    let mut reports = Vec::new();
    let Ok(entries) = std::fs::read_dir(target) else {
        return vec![BoardValidationReport {
            board_dir: target.to_path_buf(),
            spec: None,
            board_id: None,
            firmware_version: None,
            checks: Vec::new(),
            errors: vec![format!(
                "directory does not exist or is unreadable: {}",
                target.display()
            )],
        }];
    };

    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("board.toml").is_file())
        .collect();
    subdirs.sort();

    if subdirs.is_empty() {
        return vec![BoardValidationReport {
            board_dir: target.to_path_buf(),
            spec: None,
            board_id: None,
            firmware_version: None,
            checks: Vec::new(),
            errors: vec![format!(
                "no board.toml found in {} or its immediate subdirectories",
                target.display()
            )],
        }];
    }

    for dir in subdirs {
        reports.push(validate_board_dir(&dir, firmware_src_root));
    }
    reports
}

/// Validate a single `<board-id>/` directory offline.
pub fn validate_board_dir(
    board_dir: &Path,
    firmware_src_root: Option<&Path>,
) -> BoardValidationReport {
    let mut report = BoardValidationReport {
        board_dir: board_dir.to_path_buf(),
        spec: None,
        board_id: None,
        firmware_version: None,
        checks: Vec::new(),
        errors: Vec::new(),
    };

    let toml_path = board_dir.join("board.toml");
    let raw = match std::fs::read_to_string(&toml_path) {
        Ok(s) => s,
        Err(err) => {
            report
                .errors
                .push(format!("cannot read {}: {err}", toml_path.display()));
            return report;
        }
    };

    let spec: BoardSpec = match toml::from_str(&raw) {
        Ok(s) => s,
        Err(err) => {
            report
                .errors
                .push(format!("invalid TOML in {}: {err}", toml_path.display()));
            return report;
        }
    };

    report.spec = Some(spec.clone());
    report.board_id = Some(spec.id.clone());
    report.firmware_version = Some(spec.firmware_version.clone());

    check_metadata(&spec, &mut report);
    if let Some(dir_name) = board_dir.file_name().and_then(|n| n.to_str())
        && dir_name != spec.id
    {
        report.errors.push(format!(
            "folder name '{}' does not match board id '{}'",
            dir_name, spec.id
        ));
    }

    if super::flash::validate_filename(&spec).is_err() {
        return report;
    }
    // 5. Flash method & firmware binary verification
    let fw_path = board_dir.join(&spec.firmware);
    let fw_bytes = match std::fs::read(&fw_path) {
        Ok(b) => Some(b),
        Err(err) => {
            report.errors.push(format!(
                "missing firmware binary {}: {err}",
                fw_path.display()
            ));
            None
        }
    };

    match spec.flash_method.as_str() {
        "esp-slip" => {
            if let Some(ref bytes) = fw_bytes {
                if let Err(e) = super::flash::esp_slip::validate_esp_image(&spec, bytes) {
                    report.errors.push(e.to_string());
                } else {
                    report.checks.push(format!(
                        "esp-slip image {} ({} bytes, magic 0xE9)",
                        spec.firmware,
                        bytes.len()
                    ));
                }
            }
        }
        "rp2040-uf2" => {
            if let Some(ref bytes) = fw_bytes {
                if let Err(err) = validate_uf2_image(bytes) {
                    report
                        .errors
                        .push(format!("invalid UF2 firmware {}: {err}", spec.firmware));
                } else {
                    report.checks.push(format!(
                        "rp2040-uf2 image {} ({} bytes, {} blocks)",
                        spec.firmware,
                        bytes.len(),
                        bytes.len() / 512
                    ));
                }
            }
        }
        _ => {}
    }

    // 6. Runtime overlay loadability check (using parent dir)
    if let Some(parent) = board_dir.parent() {
        let overlaid = BoardManifest::embedded().with_overlay_dirs(&[parent.to_path_buf()]);
        match overlaid.by_id(&spec.id) {
            Some(loaded) if loaded.source_dir.as_deref() == Some(board_dir) => {
                report
                    .checks
                    .push("loads cleanly as runtime overlay".into());
            }
            _ => {
                report.errors.push(format!(
                    "BoardManifest::load_with_overlays did not register '{}'",
                    spec.id
                ));
            }
        }
    }

    // 7. Firmware source `hi` version agreement (when matching firmware/<id>/src/main.cpp exists)
    let candidate_src = firmware_src_root
        .map(|root| root.join(&spec.id).join("src").join("main.cpp"))
        .or_else(|| {
            board_dir.parent().and_then(|d| d.parent()).map(|repo| {
                repo.join("firmware")
                    .join(&spec.id)
                    .join("src")
                    .join("main.cpp")
            })
        });

    if let Some(src_path) = candidate_src
        && src_path.is_file()
    {
        match std::fs::read_to_string(&src_path) {
            Ok(src) => {
                if source_matches_board_version(&src, &spec.id, &spec.firmware_version) {
                    report.checks.push(format!(
                        "firmware source matches {} {}",
                        spec.id, spec.firmware_version
                    ));
                } else {
                    report.errors.push(format!(
                        "version mismatch: {} does not declare board '{}' version '{}'",
                        src_path.display(),
                        spec.id,
                        spec.firmware_version
                    ));
                }
            }
            Err(err) => {
                report.errors.push(format!(
                    "failed to read firmware source {}: {err}",
                    src_path.display()
                ));
            }
        }
    }

    report
}

pub(super) fn validate_spec(spec: &BoardSpec) -> Result<(), String> {
    let mut report = BoardValidationReport::default();
    check_metadata(spec, &mut report);
    if report.errors.is_empty() {
        Ok(())
    } else {
        Err(report.errors.join(", "))
    }
}

fn check_metadata(spec: &BoardSpec, report: &mut BoardValidationReport) {
    if let Err(e) = super::flash::validate_filename(spec) {
        report.errors.push(e.to_string());
    }
    if spec.faces.iter().any(|f| !super::protocol::valid_face(f)) {
        report.errors.push("invalid face token".into());
    }
    if spec.post_reset_ms.is_some_and(|ms| ms > 60000) {
        report.errors.push("post_reset_ms exceeds 60000".into());
    }
    // 1. Board ID & directory name agreement
    if !is_valid_board_id(&spec.id) {
        report.errors.push(format!(
            "invalid board id '{}': must be lowercase kebab-case [a-z0-9-]",
            spec.id
        ));
    } else {
        report.checks.push(format!("id '{}'", spec.id));
    }
    if spec.name.trim().is_empty() {
        report.errors.push("name must not be empty".into());
    }

    // 2. USB VID:PID patterns
    if spec.vid_pid.is_empty() {
        report
            .errors
            .push("vid_pid must contain at least one VID:PID entry".into());
    } else {
        for pat in &spec.vid_pid {
            if !is_valid_vid_pid(pat) {
                report.errors.push(format!(
                    "invalid vid_pid entry '{pat}': expected XXXX:YYYY or XXXX:* hex"
                ));
            }
        }
        if report.errors.is_empty() {
            report
                .checks
                .push(format!("{} vid_pid rule(s)", spec.vid_pid.len()));
        }
    }

    // 3. Semver firmware version
    if !is_valid_semver(&spec.firmware_version) {
        report.errors.push(format!(
            "firmware_version '{}' must be MAJOR.MINOR.PATCH semver",
            spec.firmware_version
        ));
    } else {
        report
            .checks
            .push(format!("semver {}", spec.firmware_version));
    }

    // 4. Capabilities bounds
    if !(1..=60).contains(&spec.default_hz) {
        report.errors.push(format!(
            "default_hz {} out of supported range 1..=60",
            spec.default_hz
        ));
    }
    if !(64..=256).contains(&spec.default_max) {
        report.errors.push(format!(
            "default_max {} out of suzu_core range 64..=256",
            spec.default_max
        ));
    }
    if let Some(n) = spec.default_max_entries
        && !(1..=64).contains(&n)
    {
        report.errors.push(format!(
            "default_max_entries {n} out of suzu_core range 1..=64"
        ));
    }
    if let Some(n) = spec.default_max_key
        && !(8..=64).contains(&n)
    {
        report
            .errors
            .push(format!("default_max_key {n} out of suzu_core range 8..=64"));
    }
    if let Some(n) = spec.default_max_val
        && !(16..=256).contains(&n)
    {
        report.errors.push(format!(
            "default_max_val {n} out of suzu_core range 16..=256"
        ));
    }
    if spec.default_want.is_empty() {
        report
            .errors
            .push("default_want must list at least one key prefix".into());
    }
    if spec.faces.is_empty() {
        report
            .errors
            .push("faces must list at least one face id".into());
    } else {
        report.checks.push(format!(
            "{} Hz / {} B / {} face(s)",
            spec.default_hz,
            spec.default_max,
            spec.faces.len()
        ));
    }

    match spec.flash_method.as_str() {
        "esp-slip" => {
            if spec
                .chip_magic
                .as_deref()
                .is_none_or(|m| parse_hex_u32(m).is_none())
            {
                report.errors.push(
                    "flash_method='esp-slip' requires valid hex chip_magic (e.g. '0xfff0c101')"
                        .into(),
                );
            }
            if let Some(off) = spec.flash_offset.as_deref()
                && parse_hex_u32(off).is_none()
            {
                report.errors.push(format!(
                    "invalid flash_offset '{off}': expected hex address"
                ));
            }
        }
        "rp2040-uf2" => {
            if spec
                .uf2_board_id
                .as_deref()
                .is_none_or(|id| id.trim().is_empty())
            {
                report.errors.push(
                    "flash_method='rp2040-uf2' requires non-empty uf2_board_id (e.g. 'RPI-RP2')"
                        .into(),
                );
            }
        }
        other => {
            report.errors.push(format!(
                "unsupported flash_method '{other}': expected 'esp-slip' or 'rp2040-uf2'"
            ));
        }
    }
}
fn is_valid_board_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

fn is_valid_vid_pid(pat: &str) -> bool {
    let Some((vid, pid)) = pat.split_once(':') else {
        return false;
    };
    let vid_ok = vid.len() == 4 && u16::from_str_radix(vid, 16).is_ok();
    let pid_ok = pid == "*" || (pid.len() == 4 && u16::from_str_radix(pid, 16).is_ok());
    vid_ok && pid_ok
}

fn is_valid_semver(v: &str) -> bool {
    let mut parts = v.split('.');
    let Some(a) = parts.next() else { return false };
    let Some(b) = parts.next() else { return false };
    let Some(c) = parts.next() else { return false };
    parts.next().is_none()
        && v.bytes().all(|c| c.is_ascii_digit() || c == b'.')
        && a.parse::<u32>().is_ok()
        && b.parse::<u32>().is_ok()
        && c.parse::<u32>().is_ok()
}

fn parse_hex_u32(raw: &str) -> Option<u32> {
    let stripped = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or(raw.trim());
    u32::from_str_radix(stripped, 16).ok()
}

fn source_matches_board_version(src: &str, board_id: &str, version: &str) -> bool {
    // Pattern 1: inline `hi` literal containing `<board_id> <version>`
    let inline = format!("{board_id} {version}");
    if src.contains(&inline) {
        return true;
    }
    // Pattern 2: separate constants `BOARD_ID = "<board_id>"` and `FW_VERSION = "<version>"`
    let has_id = src.contains(&format!("\"{board_id}\""));
    let has_ver = src.contains(&format!("\"{version}\""));
    has_id && has_ver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_all_repository_board_packs_and_firmware_versions() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root");
        let devices_dir = repo_root.join("devices");
        let firmware_dir = repo_root.join("firmware");

        let reports = validate_path(&devices_dir, Some(&firmware_dir));
        assert_eq!(reports.len(), 3, "expected 3 official board packs");
        let embedded = BoardManifest::embedded();
        for r in &reports {
            assert!(
                r.is_ok(),
                "board pack {} failed validation: {:?}",
                r.board_dir.display(),
                r.errors
            );
            let spec = embedded.by_id(r.board_id.as_deref().unwrap()).unwrap();
            let bytes =
                crate::device::flash::embedded_firmware_bytes(&spec.id, &spec.firmware).unwrap();
            assert!(
                bytes == std::fs::read(r.board_dir.join(&spec.firmware)).unwrap(),
                "embedded firmware differs for {}",
                spec.id
            );
            assert!(
                r.checks
                    .iter()
                    .any(|c| c.contains("firmware source matches")),
                "expected source version agreement check for {:?}",
                r.board_id
            );
        }
    }

    #[test]
    fn catches_missing_firmware_bad_magic_and_version_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let pack = tmp.path().join("devices").join("test-board");
        let fw_src = tmp.path().join("firmware").join("test-board").join("src");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::create_dir_all(&fw_src).unwrap();

        std::fs::write(
            pack.join("board.toml"),
            r#"
id = "test-board"
name = "Test Board"
vid_pid = ["1a86:7523"]
flash_method = "esp-slip"
chip_magic = "0xfff0c101"
flash_offset = "0x0"
firmware = "test-board.bin"
firmware_version = "0.2.0"
default_want = ["host.", "sys.", "cfg."]
default_hz = 5
default_max = 128
faces = ["default"]
"#,
        )
        .unwrap();
        // Wrong header byte (0x00 instead of 0xE9)
        std::fs::write(pack.join("test-board.bin"), vec![0u8; 8192]).unwrap();
        // Mismatched version in firmware source (0.1.0 vs 0.2.0)
        std::fs::write(
            fw_src.join("main.cpp"),
            "void emit_hi() { Serial.println(\"hi x test-board 0.1.0\"); }\n",
        )
        .unwrap();

        let report = validate_board_dir(&pack, Some(&tmp.path().join("firmware")));
        assert!(!report.is_ok());
        assert!(report.errors.iter().any(|e| e.contains("0xE9")));
        assert!(report.errors.iter().any(|e| e.contains("version mismatch")));
    }
}
