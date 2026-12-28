//! Pure-Rust silicon-verified RP2040 UF2 bootloader discovery and flashing.
//!
//! Mandatory safety gate: `<root>/INFO_UF2.TXT` must exist and report a
//! `Board-ID` matching or starting with `spec.uf2_board_id` (e.g. `RPI-RP2`)
//! before a single byte of firmware is copied.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::device::flash::FlashProgress;
use crate::device::manifest::BoardSpec;

/// Standard UF2 block size in bytes.
pub const UF2_BLOCK_SIZE: usize = 512;
/// UF2 `magicStart0` (`"UF2\n"`, little-endian).
pub const UF2_MAGIC_START0: u32 = 0x0A32_4655;
/// UF2 `magicStart1` (little-endian).
pub const UF2_MAGIC_START1: u32 = 0x9E5D_5157;
/// Default expected UF2 `Board-ID` for RP2040 boards.
pub const DEFAULT_UF2_BOARD_ID: &str = "RPI-RP2";
/// Poll interval while waiting for `RPI-RP2` USB mass-storage mount.
pub const UF2_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Metadata extracted from a mounted UF2 bootloader volume (`INFO_UF2.TXT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uf2VolumeInfo {
    pub uncertain: bool,
    pub root: PathBuf,
    pub model: Option<String>,
    pub board_id: Option<String>,
}

/// Parse `Model:` and `Board-ID:` fields from `INFO_UF2.TXT`.
pub fn parse_info_uf2(content: &str) -> (Option<String>, Option<String>) {
    let mut model = None;
    let mut board_id = None;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        if val.is_empty() {
            continue;
        }
        if key.eq_ignore_ascii_case("Model") && model.is_none() {
            model = Some(val.to_string());
        } else if key.eq_ignore_ascii_case("Board-ID") && board_id.is_none() {
            board_id = Some(val.to_string());
        }
    }
    (model, board_id)
}

/// Mandatory silicon gate: read `<root>/INFO_UF2.TXT` and verify `Board-ID`
/// matches or starts with `expected_board_id` before writing any bytes.
pub fn verify_uf2_volume(root: &Path, expected_board_id: &str) -> Result<Uf2VolumeInfo> {
    let expected = expected_board_id.trim();
    if expected.is_empty() {
        bail!("expected UF2 Board-ID cannot be empty");
    }

    let info_path = root.join("INFO_UF2.TXT");
    let content = std::fs::read_to_string(&info_path).with_context(|| {
        format!(
            "missing or unreadable '{}' — aborting before writing any bytes",
            info_path.display()
        )
    })?;
    check_info(root, expected, &content)
}

fn check_info(root: &Path, expected: &str, content: &str) -> Result<Uf2VolumeInfo> {
    let info_path = root.join("INFO_UF2.TXT");
    let (model, board_id) = parse_info_uf2(content);
    let Some(actual) = board_id.as_deref() else {
        bail!(
            "'{}' is missing a Board-ID line (expected '{expected}') — aborting before writing any bytes",
            info_path.display()
        );
    };

    if actual != expected
        && !actual
            .strip_prefix(expected)
            .is_some_and(|suffix| suffix.starts_with('-'))
    {
        bail!(
            "UF2 Board-ID mismatch at '{}': expected '{expected}', detected '{actual}' — aborting before writing any bytes",
            root.display()
        );
    }

    Ok(Uf2VolumeInfo {
        uncertain: false,
        root: root.to_path_buf(),
        model,
        board_id,
    })
}

/// Scan mounted volumes for UF2 bootloaders matching `expected_board_id`.
pub fn find_uf2_volumes(expected_board_id: &str) -> Vec<Uf2VolumeInfo> {
    find_uf2_volumes_in_roots(candidate_uf2_roots(), expected_board_id)
}

fn find_uf2_volumes_in_roots(
    roots: impl IntoIterator<Item = PathBuf>,
    expected_board_id: &str,
) -> Vec<Uf2VolumeInfo> {
    let mut volumes = Vec::new();
    for root in roots {
        if !root.join("INFO_UF2.TXT").is_file() {
            continue;
        }
        if let Ok(info) = verify_uf2_volume(&root, expected_board_id) {
            volumes.push(info);
        }
    }
    volumes
}

#[cfg(windows)]
fn candidate_uf2_roots() -> Vec<PathBuf> {
    // Never probe C:\ system drive; check D:\..Z:\ only.
    ('D'..='Z')
        .map(|letter| PathBuf::from(format!("{letter}:\\")))
        .collect()
}

#[cfg(not(windows))]
fn candidate_uf2_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    collect_grandchild_dirs(Path::new("/media"), &mut roots);
    collect_grandchild_dirs(Path::new("/run/media"), &mut roots);
    collect_child_dirs(Path::new("/mnt"), &mut roots);
    collect_child_dirs(Path::new("/Volumes"), &mut roots);
    roots
}

#[cfg(not(windows))]
fn collect_child_dirs(parent: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.push(path);
        }
    }
}

#[cfg(not(windows))]
fn collect_grandchild_dirs(parent: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_child_dirs(&path, out);
        }
    }
}

/// Fail before reboot on hosts where discovery cannot see any mount parent.
/// A readable parent still does not establish automatic mounting.
pub fn check_mount_access() -> Result<()> {
    #[cfg(not(windows))]
    if !["/media", "/run/media", "/mnt", "/Volumes"]
        .iter()
        .any(|path| std::fs::read_dir(path).is_ok())
    {
        bail!(
            "no readable UF2 mount parent; enter BOOTSEL manually and use suzu setup --port <mount>"
        );
    }
    Ok(())
}

/// Trigger hands-free entry into the `RPI-RP2` bootloader via USB serial:
/// 1. Send `boot\n` at 115200 baud (supported by Suzu native RP2040 firmware).
/// 2. Perform a 1200-baud open-then-close touch (Arduino/Pico/CircuitPython).
pub fn trigger_bootloader_serial(port_name: &str) -> Result<()> {
    let port_name = port_name.trim();
    if port_name.is_empty() {
        bail!("serial port name cannot be empty");
    }

    check_mount_access()?;
    let mut port = serialport::new(port_name, 115_200)
        .timeout(Duration::from_millis(500))
        .open()
        .with_context(|| format!("failed to open '{port_name}' at 115200 baud"))?;
    let _ = port.write_data_terminal_ready(true);
    boot_or_touch(port, || {
        // Give a Suzu board time to reboot before trying the Arduino/CircuitPython touch.
        std::thread::sleep(Duration::from_millis(200));
        let mut port = serialport::new(port_name, 1_200)
            .timeout(Duration::from_millis(500))
            .open()
            .with_context(|| format!("failed to open '{port_name}' at 1200 baud"))?;
        port.write_data_terminal_ready(true)?;
        std::thread::sleep(Duration::from_millis(50));
        port.write_data_terminal_ready(false)?;
        std::thread::sleep(Duration::from_millis(50));
        Ok(())
    })
}

fn boot_or_touch(mut port: impl Write, touch: impl FnOnce() -> Result<()>) -> Result<()> {
    let boot = port.write_all(b"boot\n").and_then(|()| port.flush());
    drop(port);
    // A successful boot can make the port disappear. Other sketches may reject
    // the command entirely but still respond to the 1200-baud touch.
    match (boot, touch()) {
        (Err(boot_err), Err(touch_err)) => Err(touch_err.context(format!(
            "boot command failed ({boot_err}) and 1200-baud touch failed"
        ))),
        _ => Ok(()),
    }
}

/// Validate that `image` starts with UF2 magic bytes (`UF2\n`, `0x9E5D5157`)
/// and has a non-zero length divisible by 512 bytes.
pub fn validate_uf2_image(image: &[u8]) -> Result<()> {
    if image.is_empty() || !image.len().is_multiple_of(UF2_BLOCK_SIZE) {
        bail!(
            "invalid UF2 image length {} bytes (must be a non-zero multiple of {UF2_BLOCK_SIZE} bytes)",
            image.len()
        );
    }
    let mut pages = HashSet::new();
    for (index, block) in image.as_chunks::<UF2_BLOCK_SIZE>().0.iter().enumerate() {
        let word = |off: usize| u32::from_le_bytes(block[off..off + 4].try_into().unwrap());
        if word(0) != UF2_MAGIC_START0 || word(4) != UF2_MAGIC_START1 || word(508) != 0x0ab16f30 {
            bail!("invalid UF2 magic at block {index}");
        }
        if word(20) as usize != index
            || word(24) as usize != image.len() / UF2_BLOCK_SIZE
            || word(16) != 256
            || !word(12).is_multiple_of(256)
            || !pages.insert(word(12))
            || !matches!(word(8), 0 | 0x2000)
            || (word(8) == 0x2000 && word(28) != 0xe48bff56)
            || word(12) < 0x10000000
            || word(12).saturating_add(word(16)) > 0x11000000
        {
            bail!("invalid RP2040 UF2 header at block {index}");
        }
    }
    Ok(())
}

pub(crate) fn required_board_id(spec: &BoardSpec) -> Result<&str> {
    spec.uf2_board_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("missing UF2 Board-ID for '{}'", spec.id))
}

/// Verify `INFO_UF2.TXT`, validate `image`, and write `<root>/<spec.firmware>`.
///
/// RP2040 auto-reboots as soon as the final UF2 block lands, so disconnect errors
/// on the final write, flush, or sync are reported as uncertain until a new greeting.
pub fn flash_volume(
    root: &Path,
    spec: &BoardSpec,
    image: &[u8],
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<Uf2VolumeInfo> {
    let expected_board_id = required_board_id(spec)?;

    // Mandatory silicon gate BEFORE writing a single byte.
    // All writers (daemon and direct setup) lock the same existing file.
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let mut claim = options
        .open(root.join("INFO_UF2.TXT"))
        .context("missing, unreadable or busy INFO_UF2.TXT")?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: claim owns the open file throughout flock. AsRawFd borrows
        // its live descriptor. flock takes that integer and a valid exclusive
        // nonblocking operation by value and neither closes nor owns the fd.
        // On success the lock lasts through the write until claim is dropped.
        if unsafe { libc::flock(claim.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(std::io::Error::last_os_error())
                .context("cannot claim BOOTSEL drive exclusively");
        }
    }
    #[cfg(not(any(windows, unix)))]
    bail!("exclusive BOOTSEL claims unsupported on this platform");
    let mut content = String::new();
    std::io::Read::read_to_string(&mut claim, &mut content)?;
    let mut info = check_info(root, expected_board_id.trim(), &content)?;
    super::validate_filename(spec)?;
    validate_uf2_image(image)?;

    let total_blocks = (image.len() / UF2_BLOCK_SIZE) as u32;
    progress(FlashProgress::ErasingAndWriting {
        total_bytes: image.len(),
    });

    let dest_path = root.join(&spec.firmware);
    let mut file = std::fs::File::create(&dest_path)
        .with_context(|| format!("failed to create UF2 target '{}'", dest_path.display()))?;

    const CHUNK_BLOCKS: usize = 16;
    let chunk_bytes = UF2_BLOCK_SIZE * CHUNK_BLOCKS;
    let total_chunks = image.len().div_ceil(chunk_bytes);
    let mut written_blocks: u32 = 0;

    for (idx, chunk) in image.chunks(chunk_bytes).enumerate() {
        let is_last = idx + 1 == total_chunks;
        match file.write_all(chunk) {
            Ok(()) => {
                written_blocks += (chunk.len() / UF2_BLOCK_SIZE) as u32;
                progress(FlashProgress::WritingBlock {
                    written_blocks,
                    total_blocks,
                });
            }
            Err(err)
                if is_last
                    && (is_volume_disconnected_error(&err)
                        || !root.join("INFO_UF2.TXT").exists()) =>
            {
                progress(FlashProgress::ResettingBoard);
                info.uncertain = true;
                return Ok(info);
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed writing UF2 payload to '{}'", dest_path.display())
                });
            }
        }
    }

    if let Err(err) = file.flush() {
        if !is_volume_disconnected_error(&err) && root.join("INFO_UF2.TXT").exists() {
            return Err(err).with_context(|| {
                format!("failed flushing UF2 payload to '{}'", dest_path.display())
            });
        }
        progress(FlashProgress::ResettingBoard);
        info.uncertain = true;
        return Ok(info);
    }

    if let Err(err) = file.sync_all() {
        if !is_volume_disconnected_error(&err) && root.join("INFO_UF2.TXT").exists() {
            return Err(err).with_context(|| format!("failed syncing {}", dest_path.display()));
        }
        info.uncertain = true;
    }
    progress(FlashProgress::ResettingBoard);
    Ok(info)
}

fn is_volume_disconnected_error(err: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    if matches!(
        err.kind(),
        ErrorKind::NotFound | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof
    ) {
        return true;
    }
    match err.raw_os_error() {
        // Windows: ERROR_NOT_READY(21), ERROR_WRITE_FAULT(29), ERROR_GEN_FAILURE(31),
        // ERROR_DEV_NOT_EXIST(55), ERROR_NO_SUCH_DEVICE(433), ERROR_INVALID_HANDLE(6)
        #[cfg(windows)]
        Some(2 | 3 | 6 | 20 | 21 | 29 | 31 | 55 | 433) => true,
        // Unix: EIO(5), ENXIO(6), ENODEV(19), ESHUTDOWN(108)
        #[cfg(not(windows))]
        Some(5 | 6 | 19 | 108) => true,
        _ => false,
    }
}

/// Select a single unambiguous already-mounted UF2 volume matching `expected_board_id`.
/// Returns `Ok(None)` when none are mounted, `Ok(Some(v))` when exactly one matches,
/// and an error (refusing to write) if multiple matching UF2 volumes are mounted.
pub fn select_single_existing_uf2_volume(
    volumes: &[Uf2VolumeInfo],
    expected_board_id: &str,
) -> Result<Option<Uf2VolumeInfo>> {
    match volumes {
        [] => Ok(None),
        [only] => Ok(Some(only.clone())),
        many => {
            let paths: Vec<String> = many.iter().map(|v| v.root.display().to_string()).collect();
            bail!(
                "multiple UF2 volumes matching '{expected_board_id}' are mounted ({}) — refusing to write; pass `--port <DRIVE>` to select the intended volume",
                paths.join(", ")
            );
        }
    }
}

/// Select a single newly mounted UF2 volume (excluding `pre_existing` mounts observed
/// before triggering the target board's bootloader). Refuses to write if multiple new
/// matching volumes appear simultaneously.
pub fn select_new_uf2_volume(
    volumes: &[Uf2VolumeInfo],
    pre_existing: &HashSet<PathBuf>,
    expected_board_id: &str,
) -> Result<Option<Uf2VolumeInfo>> {
    let newly_mounted: Vec<&Uf2VolumeInfo> = volumes
        .iter()
        .filter(|v| !pre_existing.contains(&v.root))
        .collect();
    match newly_mounted.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some((*only).clone())),
        many => {
            let paths: Vec<String> = many.iter().map(|v| v.root.display().to_string()).collect();
            bail!(
                "multiple new UF2 volumes matching '{expected_board_id}' mounted simultaneously ({}) — refusing to write; unplug extra boards or pass `--port <DRIVE>` explicitly",
                paths.join(", ")
            );
        }
    }
}

/// Poll `find_uf2_volumes` every 250 ms until `expected_board_id` mounts or `timeout` expires.
/// Fails cleanly if multiple matching UF2 volumes are mounted ambiguously.
pub fn wait_for_uf2_volume(expected_board_id: &str, timeout: Duration) -> Result<Uf2VolumeInfo> {
    wait_for_new_uf2_volume(expected_board_id, &HashSet::new(), timeout)
}

/// Poll `find_uf2_volumes` every 250 ms until a single *new* UF2 volume (not in `pre_existing`)
/// matching `expected_board_id` mounts, or fail cleanly on ambiguity or timeout.
pub fn wait_for_new_uf2_volume(
    expected_board_id: &str,
    pre_existing: &HashSet<PathBuf>,
    timeout: Duration,
) -> Result<Uf2VolumeInfo> {
    wait_for_new_uf2_volume_with(
        expected_board_id,
        pre_existing,
        timeout,
        UF2_POLL_INTERVAL,
        || find_uf2_volumes(expected_board_id),
    )
}

fn wait_for_new_uf2_volume_with(
    expected_board_id: &str,
    pre_existing: &HashSet<PathBuf>,
    timeout: Duration,
    poll_interval: Duration,
    mut scan: impl FnMut() -> Vec<Uf2VolumeInfo>,
) -> Result<Uf2VolumeInfo> {
    let deadline = Instant::now() + timeout;
    let mut observed = None;
    loop {
        let current = scan();
        let candidate = select_new_uf2_volume(&current, pre_existing, expected_board_id)?;
        if let Some(prev) = observed {
            if candidate.as_ref() != Some(&prev) {
                bail!("BOOTSEL selection changed during mount; use --port <drive>");
            }
            return Ok(prev);
        }
        observed = candidate;
        let now = Instant::now();
        if now >= deadline {
            if !pre_existing.is_empty() {
                let existing: Vec<String> = pre_existing
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                bail!(
                    "timed out after {}s waiting for a new UF2 volume '{}' (ignored pre-existing mount(s): {}; pass `--port <DRIVE>` to target a specific volume)",
                    timeout.as_secs(),
                    expected_board_id,
                    existing.join(", ")
                );
            }
            bail!(
                "timed out after {}s waiting for UF2 volume '{}' to mount (hold BOOTSEL while plugging in the board and retry)",
                timeout.as_secs(),
                expected_board_id
            );
        }
        let sleep_for = poll_interval.min(deadline - now);
        std::thread::sleep(sleep_for);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::manifest::BoardManifest;

    #[test]
    fn bootloader_touch_can_recover_write_or_flush_failure() {
        struct RejectFlush;
        impl Write for RejectFlush {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::other("flush rejected"))
            }
        }

        // A zero-length memory sink rejects write_all without touching hardware.
        let mut touches = 0;
        let mut touch = || {
            touches += 1;
            Ok(())
        };
        boot_or_touch(&mut [][..], &mut touch).unwrap();
        boot_or_touch(RejectFlush, &mut touch).unwrap();
        assert_eq!(touches, 2);

        let mut sent = Vec::new();
        boot_or_touch(&mut sent, || bail!("port disappeared")).unwrap();
        assert_eq!(sent, b"boot\n");
        let err = boot_or_touch(RejectFlush, || bail!("touch rejected")).unwrap_err();
        let message = format!("{err:#}");
        assert!(message.contains("flush rejected") && message.contains("touch rejected"));
    }

    fn make_valid_uf2(blocks: usize) -> Vec<u8> {
        let mut buf = vec![0u8; blocks * UF2_BLOCK_SIZE];
        for i in 0..blocks {
            let off = i * UF2_BLOCK_SIZE;
            for (at, n) in [
                (12, 0x10000000u32 + 256 * i as u32),
                (16, 256),
                (20, i as u32),
                (24, blocks as u32),
                (508, 0x0ab16f30),
            ] {
                buf[off + at..off + at + 4].copy_from_slice(&n.to_le_bytes());
            }
            buf[off..off + 4].copy_from_slice(&UF2_MAGIC_START0.to_le_bytes());
            buf[off + 4..off + 8].copy_from_slice(&UF2_MAGIC_START1.to_le_bytes());
        }
        buf
    }

    #[test]
    fn rejects_overlapping_misaligned_short_and_unsupported_uf2_blocks() {
        for (offset, value) in [
            (524, 0x10000000u32),
            (524, 0x10000101),
            (16, 1),
            (8, 1),
            (8, 0x2000),
            (12, 0xffffff00),
        ] {
            let mut bytes = make_valid_uf2(2);
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(validate_uf2_image(&bytes).is_err());
        }
    }

    #[test]
    fn parse_info_uf2_extracts_model_and_board_id() {
        let sample = "\
UF2 Bootloader v3.0\r\n\
Model: Raspberry Pi RP2\r\n\
Board-ID: RPI-RP2\r\n";
        let (model, board_id) = parse_info_uf2(sample);
        assert_eq!(model.as_deref(), Some("Raspberry Pi RP2"));
        assert_eq!(board_id.as_deref(), Some("RPI-RP2"));

        let partial = "UF2 Bootloader v2.0\nBoard-ID: RPI-RP2-Custom\n";
        let (model2, board_id2) = parse_info_uf2(partial);
        assert_eq!(model2, None);
        assert_eq!(board_id2.as_deref(), Some("RPI-RP2-Custom"));

        let empty = "UF2 Bootloader v1.0\nModel:   \n";
        assert_eq!(parse_info_uf2(empty), (None, None));
    }

    #[test]
    fn verify_uf2_volume_rejects_missing_and_mismatched_info() {
        let dir = tempfile::tempdir().unwrap();

        // Missing INFO_UF2.TXT
        let err_missing = verify_uf2_volume(dir.path(), "RPI-RP2").unwrap_err();
        assert!(err_missing.to_string().contains("INFO_UF2.TXT"));

        // Missing Board-ID line
        std::fs::write(
            dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Unknown\n",
        )
        .unwrap();
        let err_no_id = verify_uf2_volume(dir.path(), "RPI-RP2").unwrap_err();
        assert!(err_no_id.to_string().contains("missing a Board-ID"));

        // Mismatched Board-ID
        std::fs::write(
            dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Feather M0\nBoard-ID: SAMD21-XPRO\n",
        )
        .unwrap();
        let err_mismatch = verify_uf2_volume(dir.path(), "RPI-RP2").unwrap_err();
        let msg = err_mismatch.to_string();
        assert!(msg.contains("mismatch"));
        assert!(msg.contains("SAMD21-XPRO"));

        // Valid Board-ID
        std::fs::write(
            dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n",
        )
        .unwrap();
        let info = verify_uf2_volume(dir.path(), "RPI-RP2").unwrap();
        assert_eq!(info.model.as_deref(), Some("Raspberry Pi RP2"));
        assert_eq!(info.board_id.as_deref(), Some("RPI-RP2"));
    }

    #[test]
    fn flash_volume_rejects_non_uf2_bytes_before_any_write() {
        let manifest = BoardManifest::embedded();
        let spec = manifest.by_id("rp2040-matrix").unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n",
        )
        .unwrap();

        let dest = dir.path().join(&spec.firmware);
        let mut events = Vec::new();

        // Non-512-byte multiple
        let err_len =
            flash_volume(dir.path(), spec, &[0u8; 100], &mut |e| events.push(e)).unwrap_err();
        assert!(err_len.to_string().contains("512"));
        assert!(!dest.exists());
        assert!(events.is_empty());

        // Bad magic header (even when 512 bytes)
        let err_magic =
            flash_volume(dir.path(), spec, &[0xAAu8; 512], &mut |e| events.push(e)).unwrap_err();
        assert!(err_magic.to_string().contains("invalid UF2 magic"));
        assert!(!dest.exists());
        assert!(events.is_empty());

        // Mismatched INFO_UF2.TXT blocks write even when UF2 bytes are valid
        std::fs::write(
            dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nBoard-ID: ESP32-S2\n",
        )
        .unwrap();
        let valid = make_valid_uf2(1);
        let err_board =
            flash_volume(dir.path(), spec, &valid, &mut |e| events.push(e)).unwrap_err();
        assert!(err_board.to_string().contains("mismatch"));
        assert!(!dest.exists());
        assert!(events.is_empty());
    }

    #[test]
    fn concurrent_writer_cannot_create_a_second_target() {
        let manifest = BoardManifest::embedded();
        let spec = manifest.by_id("rp2040-matrix").unwrap();
        let mut other = spec.clone();
        other.firmware = "other.uf2".into();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("INFO_UF2.TXT"), "Board-ID: RPI-RP2").unwrap();
        let payload = make_valid_uf2(2);
        let mut attempted = false;
        flash_volume(dir.path(), spec, &payload, &mut |ev| {
            if matches!(ev, FlashProgress::ErasingAndWriting { .. }) {
                attempted = true;
                assert!(
                    flash_volume(dir.path(), &other, &payload, &mut |_| panic!(
                        "second writer"
                    ))
                    .is_err()
                );
            }
        })
        .unwrap();
        assert!(attempted && !dir.path().join(&other.firmware).exists());
        flash_volume(dir.path(), &other, &payload, &mut |_| {}).unwrap();
    }

    #[test]
    fn flash_volume_writes_valid_512_byte_uf2_payload_cleanly() {
        let manifest = BoardManifest::embedded();
        let spec = manifest.by_id("rp2040-matrix").unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n",
        )
        .unwrap();

        let payload = make_valid_uf2(2);
        let mut events = Vec::new();
        let info = flash_volume(dir.path(), spec, &payload, &mut |e| events.push(e)).unwrap();

        assert_eq!(info.board_id.as_deref(), Some("RPI-RP2"));
        assert_eq!(info.model.as_deref(), Some("Raspberry Pi RP2"));

        let written = std::fs::read(dir.path().join(&spec.firmware)).unwrap();
        assert_eq!(written, payload);
        assert_eq!(
            events,
            vec![
                FlashProgress::ErasingAndWriting { total_bytes: 1024 },
                FlashProgress::WritingBlock {
                    written_blocks: 2,
                    total_blocks: 2,
                },
                FlashProgress::ResettingBoard,
            ]
        );
    }

    #[test]
    fn find_uf2_volumes_in_roots_filters_by_board_id() {
        let rp2_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            rp2_dir.path().join("INFO_UF2.TXT"),
            "Model: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n",
        )
        .unwrap();

        let other_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            other_dir.path().join("INFO_UF2.TXT"),
            "Model: Other Board\nBoard-ID: OTHER-1\n",
        )
        .unwrap();

        let empty_dir = tempfile::tempdir().unwrap();

        let found = find_uf2_volumes_in_roots(
            [
                empty_dir.path().to_path_buf(),
                other_dir.path().to_path_buf(),
                rp2_dir.path().to_path_buf(),
            ],
            "RPI-RP2",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].root, rp2_dir.path());
    }

    #[test]
    fn ambiguous_or_preexisting_uf2_volumes_never_flash_wrong_board() {
        let pre_dir = tempfile::tempdir().unwrap();
        let target_dir = tempfile::tempdir().unwrap();
        let extra_dir = tempfile::tempdir().unwrap();

        let pre_vol = Uf2VolumeInfo {
            uncertain: false,
            root: pre_dir.path().to_path_buf(),
            model: Some("Raspberry Pi RP2".into()),
            board_id: Some("RPI-RP2".into()),
        };
        let target_vol = Uf2VolumeInfo {
            uncertain: false,
            root: target_dir.path().to_path_buf(),
            model: Some("Raspberry Pi RP2".into()),
            board_id: Some("RPI-RP2".into()),
        };
        let extra_vol = Uf2VolumeInfo {
            uncertain: false,
            root: extra_dir.path().to_path_buf(),
            model: Some("Raspberry Pi RP2".into()),
            board_id: Some("RPI-RP2".into()),
        };

        // 1. Multiple already-mounted matching drives -> refuse with clear guidance
        let err =
            select_single_existing_uf2_volume(&[pre_vol.clone(), target_vol.clone()], "RPI-RP2")
                .unwrap_err();
        assert!(err.to_string().contains("multiple UF2 volumes"));
        assert!(err.to_string().contains("--port"));

        // 2. Pre-existing mount is ignored while waiting for a newly rebooted board
        let pre_existing: HashSet<PathBuf> = [pre_vol.root.clone()].into_iter().collect();
        let mut ticks = 0usize;
        let selected = wait_for_new_uf2_volume_with(
            "RPI-RP2",
            &pre_existing,
            Duration::from_millis(200),
            Duration::from_millis(5),
            || {
                ticks += 1;
                if ticks < 3 {
                    vec![pre_vol.clone()]
                } else {
                    vec![pre_vol.clone(), target_vol.clone()]
                }
            },
        )
        .unwrap();
        assert_eq!(selected.root, target_vol.root);

        // 3. If only pre-existing mount exists until timeout -> refuse to touch it
        let err_timeout = wait_for_new_uf2_volume_with(
            "RPI-RP2",
            &pre_existing,
            Duration::from_millis(15),
            Duration::from_millis(5),
            || vec![pre_vol.clone()],
        )
        .unwrap_err();
        assert!(
            err_timeout
                .to_string()
                .contains("ignored pre-existing mount")
        );
        assert!(err_timeout.to_string().contains("--port"));

        let mut scans = 0;
        let delayed = wait_for_new_uf2_volume_with(
            "RPI-RP2",
            &pre_existing,
            Duration::from_secs(1),
            Duration::from_millis(1),
            || {
                scans += 1;
                if scans == 1 {
                    vec![target_vol.clone()]
                } else {
                    vec![target_vol.clone(), extra_vol.clone()]
                }
            },
        );
        assert!(delayed.unwrap_err().to_string().contains("multiple new"));
        // 4. Two new matching mounts appearing together -> refuse ambiguously
        let err_multi =
            select_new_uf2_volume(&[pre_vol, target_vol, extra_vol], &pre_existing, "RPI-RP2")
                .unwrap_err();
        assert!(err_multi.to_string().contains("multiple new UF2 volumes"));
    }
}
