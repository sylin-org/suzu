//! Interactive and automated `suzu setup` provisioning CLI.
//!
//! Scans USB serial ports and UF2 bootloader drives against the embedded
//! `BoardManifest`, probes an optional running `suzu serve` instance over
//! loopback HTTP for busy/live port awareness, verifies silicon identity
//! (ESP ROM `READ_REG` or RP2040 `INFO_UF2.TXT`) before erasing or writing
//! flash, and requires explicit confirmation unless `--auto` is set.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serialport::SerialPortType;

use super::{matching_boards_for_fingerprint, resolve_unambiguous_slip_board};
use crate::device::flash::rp2040_uf2::{self, DEFAULT_UF2_BOARD_ID, Uf2VolumeInfo};
use crate::device::flash::{self, ChipFingerprint, FlashOutcome, print_stderr_progress};
use crate::device::manifest::{BoardManifest, BoardSpec};
use crate::device::{DeviceInventory, DeviceKind, PortStatus};

/// Options passed from `suzu setup` CLI flags.
#[derive(Debug, Clone)]
pub struct SetupOptions {
    pub auto: bool,
    pub probe_only: bool,
    pub port: Option<String>,
    pub board: Option<String>,
    pub firmware_dir: Option<PathBuf>,
    pub devices_dir: Option<PathBuf>,
    pub host: String,
}

/// Discovered USB serial port enriched with manifest matches and live service status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedPort {
    pub port: String,
    pub vid_pid: Option<(u16, u16)>,
    pub vid_pid_str: Option<String>,
    pub status: PortStatus,
    pub matching_boards: Vec<String>,
    pub detail: Option<String>,
}

/// Entrypoint for `suzu setup`.
pub fn run(opts: SetupOptions) -> Result<()> {
    let extra_dirs: Vec<PathBuf> = opts.devices_dir.iter().cloned().collect();
    let manifest = BoardManifest::load_with_overlays(&extra_dirs);
    let authority = execution_authority(&opts.host)?;
    let inventory = authority.inventory(&opts)?;
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout();

    if opts.probe_only {
        return run_probe_only(&manifest, inventory, &opts, &mut stdin, &mut stdout);
    }

    if let Some(board_id) = opts.board.as_deref() {
        let spec = resolve_board_by_id(&manifest, board_id)?;
        if spec.flash_method == "rp2040-uf2" {
            return run_uf2_board_setup(&manifest, inventory, &opts, spec, &mut stdin, &mut stdout);
        }
    }

    if let Some(port_name) = opts.port.clone() {
        if looks_like_volume_path(&port_name) {
            let vol_path = normalize_volume_path(&port_name);
            return run_for_uf2_volume_path(&manifest, &opts, &vol_path, &mut stdin, &mut stdout);
        }
        return run_for_port(
            &manifest,
            inventory,
            &opts,
            &port_name,
            &mut stdin,
            &mut stdout,
        );
    }

    let uf2_vols = rp2040_uf2::find_uf2_volumes(DEFAULT_UF2_BOARD_ID);
    let ports = scan_ports(&manifest, inventory)?;
    if ports.is_empty() && uf2_vols.is_empty() {
        print_no_ports_help(&mut stdout)?;
        return Ok(());
    }

    if ports.is_empty() {
        return run_for_uf2_volume_path(
            &manifest,
            &opts,
            &rp2040_uf2::select_single_existing_uf2_volume(&uf2_vols, DEFAULT_UF2_BOARD_ID)?
                .context("no BOOTSEL volume")?
                .root,
            &mut stdin,
            &mut stdout,
        );
    }

    if opts.auto {
        return run_auto_all(&manifest, inventory, &opts, &ports, &mut stdout);
    }

    run_interactive(
        &manifest,
        inventory,
        &opts,
        &ports,
        &uf2_vols,
        &mut stdin,
        &mut stdout,
    )
}

fn run_probe_only(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    opts: &SetupOptions,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<()> {
    if let Some(target) = opts.port.as_deref() {
        if looks_like_volume_path(target) {
            let vol_path = normalize_volume_path(target);
            return probe_uf2_volume_path(manifest, &vol_path, opts.board.as_deref(), out);
        }
        let vid_pid = find_port_vid_pid(manifest, inventory, target);
        return probe_serial_port(manifest, inventory, target, vid_pid, out);
    }

    let uf2_vols = rp2040_uf2::find_uf2_volumes(DEFAULT_UF2_BOARD_ID);
    for vol in &uf2_vols {
        print_uf2_report(manifest, vol, out)?;
    }

    let ports = scan_ports(manifest, inventory)?;
    if ports.is_empty() {
        if uf2_vols.is_empty() {
            print_no_ports_help(out)?;
        }
        return Ok(());
    }

    let picked = if ports.len() == 1 {
        &ports[0]
    } else {
        match prompt_pick_port(&ports, stdin, out)? {
            Some(p) => p,
            None => return Ok(()),
        }
    };
    probe_serial_port(manifest, inventory, &picked.port, picked.vid_pid, out)
}

fn probe_uf2_volume_path(
    manifest: &BoardManifest,
    vol_path: &Path,
    board_id: Option<&str>,
    out: &mut dyn Write,
) -> Result<()> {
    let expected = expected_uf2_board_id(manifest, board_id)?;
    let info = rp2040_uf2::verify_uf2_volume(vol_path, expected)?;
    print_uf2_report(manifest, &info, out)
}

fn probe_serial_port(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    port_name: &str,
    vid_pid: Option<(u16, u16)>,
    out: &mut dyn Write,
) -> Result<()> {
    if let Some(vp) = vid_pid
        && is_rp2040_vid_pid(manifest, vp.0, vp.1)
    {
        let uf2_vols = rp2040_uf2::find_uf2_volumes(DEFAULT_UF2_BOARD_ID);
        return print_rp2040_serial_probe_report(manifest, port_name, vp, &uf2_vols, out);
    }

    anyhow::ensure!(
        inventory.is_none(),
        "active ROM probing requires exclusive offline setup"
    );
    writeln!(out, "Probing silicon on {port_name}...")?;
    let fp = flash::esp_slip::fingerprint_port(port_name)?;
    print_fingerprint_report(manifest, port_name, &fp, vid_pid, out)
}

fn run_for_port(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    opts: &SetupOptions,
    port_name: &str,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<()> {
    let detected_vid_pid = find_port_vid_pid(manifest, inventory, port_name);

    if let Some(board_id) = opts.board.as_deref() {
        let spec = resolve_board_by_id(manifest, board_id)?;
        return confirm_and_flash(manifest, port_name, spec, opts, inventory, stdin, out, None);
    }

    if opts.auto {
        if inventory.is_some() {
            writeln!(
                out,
                "Flashing {port_name} via running `suzu serve` ({})...",
                opts.host
            )?;
            let target = live_target(inventory, port_name);
            let plan = daemon_plan(&opts.host, target, inventory, port_name)?;
            let summary = delegate(&opts.host, target, opts.board.as_deref(), plan)?;
            writeln!(out, "{summary}")?;
            return Ok(());
        }
        if let Some((vid, pid)) = detected_vid_pid
            && is_rp2040_vid_pid(manifest, vid, pid)
        {
            let spec = resolve_unambiguous_uf2_board(manifest, (vid, pid))?;
            let mut uf2_opts = opts.clone();
            uf2_opts.port = Some(port_name.to_string());
            return run_uf2_board_setup(manifest, inventory, &uf2_opts, spec, stdin, out);
        }
        warn_if_port_busy(port_name, inventory);
        let fp = flash::esp_slip::fingerprint_port(port_name)?;
        let spec = resolve_unambiguous_slip_board(manifest, &fp, detected_vid_pid)?;
        return flash_verified_spec(port_name, spec, opts, out, &fp);
    }

    let action = prompt_port_action(port_name, stdin, out)?;
    handle_port_action(
        manifest,
        inventory,
        opts,
        port_name,
        detected_vid_pid,
        action,
        stdin,
        out,
    )
}

fn run_auto_all(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    opts: &SetupOptions,
    ports: &[DetectedPort],
    out: &mut dyn Write,
) -> Result<()> {
    let mut flashed = 0usize;
    let mut skipped = 0usize;

    for port in ports {
        if matches!(
            port.status,
            PortStatus::Ignored | PortStatus::Updating | PortStatus::Busy
        ) {
            writeln!(out, "Skipping {}: port is {:?}.", port.port, port.status)?;
            skipped += 1;
            continue;
        }
        if port.status == PortStatus::Live {
            writeln!(
                out,
                "Skipping {}: port is currently live in `suzu serve` ({}). Pass --port {} explicitly if you wish to target it.",
                port.port,
                port.detail.as_deref().unwrap_or("active"),
                port.port
            )?;
            skipped += 1;
            continue;
        }

        // A BOOTSEL Board-ID is shared by a family. Require an operator to
        // choose the serial target before rebooting it, including via a daemon.
        if port
            .vid_pid
            .is_some_and(|(v, p)| is_rp2040_vid_pid(manifest, v, p))
            || port.matching_boards.iter().any(|id| {
                manifest
                    .by_id(id)
                    .is_some_and(|b| b.flash_method == "rp2040-uf2")
            })
        {
            writeln!(
                out,
                "Skipping {}: select the Matrix with --port {} or specify its BOOTSEL drive.",
                port.port, port.port
            )?;
            skipped += 1;
            continue;
        }

        if inventory.is_some() {
            writeln!(
                out,
                "Flashing {} via running `suzu serve` ({})...",
                port.port, opts.host
            )?;
            match daemon_plan(&opts.host, &port.port, inventory, &port.port)
                .and_then(|plan| delegate(&opts.host, &port.port, opts.board.as_deref(), plan))
            {
                Ok(summary) => {
                    writeln!(out, "{summary}")?;
                    flashed += 1;
                }
                Err(err) => {
                    writeln!(out, "Skipping {}: {err:#}.", port.port)?;
                    skipped += 1;
                }
            }
            continue;
        }

        writeln!(out, "Probing {}...", port.port)?;
        let fp = match flash::esp_slip::fingerprint_port(&port.port) {
            Ok(fp) => fp,
            Err(err) => {
                writeln!(out, "Skipping {}: probe failed ({err:#}).", port.port)?;
                skipped += 1;
                continue;
            }
        };

        let spec = if let Some(board_id) = opts.board.as_deref() {
            let spec = resolve_board_by_id(manifest, board_id)?;
            if let Err(err) = flash::verify_fingerprint(spec, &fp) {
                writeln!(out, "Skipping {}: {err}.", port.port)?;
                skipped += 1;
                continue;
            }
            spec
        } else {
            match resolve_unambiguous_slip_board(manifest, &fp, port.vid_pid) {
                Ok(spec) => spec,
                Err(err) => {
                    writeln!(out, "Skipping {}: {err}.", port.port)?;
                    skipped += 1;
                    continue;
                }
            }
        };

        warn_if_port_busy(&port.port, inventory);
        flash_verified_spec(&port.port, spec, opts, out, &fp)?;
        flashed += 1;
    }

    writeln!(
        out,
        "Auto setup finished: {flashed} transfers requested, {skipped} skipped."
    )?;
    Ok(())
}

fn run_interactive(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    opts: &SetupOptions,
    ports: &[DetectedPort],
    uf2_vols: &[Uf2VolumeInfo],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<()> {
    for vol in uf2_vols {
        writeln!(
            out,
            "Mounted UF2 drive: {} (Board-ID: {}, Model: {})",
            vol.root.display(),
            vol.board_id.as_deref().unwrap_or("-"),
            vol.model.as_deref().unwrap_or("-")
        )?;
    }

    writeln!(out, "Detected USB serial ports:")?;
    for (idx, p) in ports.iter().enumerate() {
        let boards = if p.matching_boards.is_empty() {
            "-".to_string()
        } else {
            p.matching_boards.join(", ")
        };
        let detail = p.detail.as_deref().unwrap_or("");
        writeln!(
            out,
            "  [{}] {:<12} {:<10} {:<10} boards=[{}] {}",
            idx + 1,
            p.port,
            p.vid_pid_str.as_deref().unwrap_or("-"),
            format!("{:?}", p.status).to_ascii_lowercase(),
            boards,
            detail
        )?;
    }

    let Some(chosen) = prompt_pick_port(ports, stdin, out)? else {
        writeln!(out, "Quit.")?;
        return Ok(());
    };

    let action = prompt_port_action(&chosen.port, stdin, out)?;
    handle_port_action(
        manifest,
        inventory,
        opts,
        &chosen.port,
        chosen.vid_pid,
        action,
        stdin,
        out,
    )
}

#[allow(clippy::too_many_arguments)]
fn handle_port_action(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    opts: &SetupOptions,
    port_name: &str,
    vid_pid: Option<(u16, u16)>,
    action: PortAction,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<()> {
    match action {
        PortAction::Probe => {
            probe_serial_port(manifest, inventory, port_name, vid_pid, out)?;
        }
        PortAction::Flash => {
            if inventory.is_some() && opts.board.is_none() {
                let target = live_target(inventory, port_name);
                let plan = daemon_plan(&opts.host, target, inventory, port_name)?;
                for (board, approval) in &plan.images {
                    writeln!(out, "  {board} sha256 {}", approval.sha256)?;
                }
                write!(
                    out,
                    "Allow the daemon to select the matching image above for {}? [y/N]: ",
                    port_name
                )?;
                out.flush()?;
                let reply = read_line_trimmed(stdin)?;
                if !matches!(reply.to_ascii_lowercase().as_str(), "y" | "yes") {
                    writeln!(out, "Aborted — no bytes written.")?;
                    return Ok(());
                }
                let summary = delegate(&opts.host, target, None, plan)?;
                writeln!(out, "{summary}")?;
                return Ok(());
            }
            let mut expected = None;
            let spec = match opts.board.as_deref() {
                Some(id) => resolve_board_by_id(manifest, id)?,
                None if vid_pid.is_some_and(|(vid, pid)| is_rp2040_vid_pid(manifest, vid, pid)) => {
                    match pick_board_for_flash(manifest, vid_pid, stdin, out)? {
                        Some(s) => s,
                        None => return Ok(()),
                    }
                }
                None => {
                    warn_if_port_busy(port_name, inventory);
                    writeln!(out, "Probing silicon on {port_name}...")?;
                    let fp = flash::esp_slip::fingerprint_port(port_name)?;
                    print_fingerprint_report(manifest, port_name, &fp, vid_pid, out)?;
                    expected = Some(fp.clone());
                    match pick_slip_board_for_fingerprint(manifest, &fp, vid_pid, stdin, out)? {
                        Some(s) => s,
                        None => return Ok(()),
                    }
                }
            };
            confirm_and_flash(
                manifest,
                port_name,
                spec,
                opts,
                inventory,
                stdin,
                out,
                expected.as_ref(),
            )?;
        }
        PortAction::Quit => {
            writeln!(out, "Quit.")?;
        }
    }
    Ok(())
}

fn run_for_uf2_volume_path(
    manifest: &BoardManifest,
    opts: &SetupOptions,
    vol_path: &Path,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<()> {
    let expected = expected_uf2_board_id(manifest, opts.board.as_deref())?;
    let vol = rp2040_uf2::verify_uf2_volume(vol_path, expected)?;
    let spec = match opts.board.as_deref() {
        Some(id) => {
            let spec = resolve_board_by_id(manifest, id)?;
            if spec.flash_method != "rp2040-uf2" {
                bail!(
                    "board '{}' ({}) uses '{}', not rp2040-uf2",
                    spec.id,
                    spec.name,
                    spec.flash_method
                );
            }
            spec
        }
        None => pick_uf2_board_for_volume(manifest, &vol, opts.auto, stdin, out)?,
    };

    let super::update::Prepared { image, digest } =
        super::update::prepare(spec, opts.firmware_dir.as_deref(), None)?;
    confirm_and_flash_uf2_volume(&vol, spec, &image, &digest, opts, stdin, out)
}

fn check_mount_baseline(
    previous: &std::collections::HashSet<PathBuf>,
    current: &[Uf2VolumeInfo],
) -> Result<()> {
    if current.len() != previous.len() || current.iter().any(|v| !previous.contains(&v.root)) {
        bail!(
            "BOOTSEL drives changed during confirmation; select the intended drive with --port <drive>"
        );
    }
    Ok(())
}

fn run_uf2_board_setup(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    opts: &SetupOptions,
    spec: &BoardSpec,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<()> {
    let expected_board_id = rp2040_uf2::required_board_id(spec)?;
    let super::update::Prepared { image, digest } =
        super::update::prepare(spec, opts.firmware_dir.as_deref(), None)?;

    if let Some(port_name) = opts.port.as_deref()
        && looks_like_volume_path(port_name)
    {
        let vol_path = normalize_volume_path(port_name);
        let vol = rp2040_uf2::verify_uf2_volume(&vol_path, expected_board_id)?;
        return confirm_and_flash_uf2_volume(&vol, spec, &image, &digest, opts, stdin, out);
    }

    let existing_vols = rp2040_uf2::find_uf2_volumes(expected_board_id);
    if opts.port.is_none()
        && let Some(vol) =
            rp2040_uf2::select_single_existing_uf2_volume(&existing_vols, expected_board_id)?
    {
        return confirm_and_flash_uf2_volume(&vol, spec, &image, &digest, opts, stdin, out);
    }

    let pre_existing: std::collections::HashSet<PathBuf> =
        existing_vols.into_iter().map(|v| v.root).collect();

    let serial_port = match opts.port.as_deref() {
        Some(p) => Some(p.to_string()),
        None if opts.auto => bail!("select an RP2040 serial port or BOOTSEL drive with --port"),
        None => pick_rp2040_serial_port(manifest, inventory, spec, stdin, out)?,
    };

    let target_label = serial_port
        .as_deref()
        .map(|p| format!("{p} -> {expected_board_id}"))
        .unwrap_or_else(|| expected_board_id.to_string());

    if !opts.auto {
        if let Some(port_name) = serial_port.as_deref() {
            warn_if_port_busy(port_name, inventory);
        }
        if !confirm_uf2_flash(&target_label, spec, image.len(), &digest, stdin, out)? {
            writeln!(out, "Aborted — no bytes written.")?;
            return Ok(());
        }
    }

    if let Some(port_name) = serial_port.as_deref() {
        if inventory.is_some() {
            let summary = delegate(
                &opts.host,
                live_target(inventory, port_name),
                Some(&spec.id),
                local_plan(inventory, port_name, spec, &digest)?,
            )?;
            writeln!(out, "{summary}")?;
            return Ok(());
        }
        warn_if_port_busy(port_name, inventory);
        check_mount_baseline(
            &pre_existing,
            &rp2040_uf2::find_uf2_volumes(expected_board_id),
        )?;
        writeln!(out, "Triggering UF2 bootloader on {port_name}...")?;
        rp2040_uf2::trigger_bootloader_serial(port_name)?;
    }

    writeln!(
        out,
        "Waiting for {expected_board_id} drive (hold BOOTSEL while plugging if needed)..."
    )?;
    let vol = rp2040_uf2::wait_for_new_uf2_volume(
        expected_board_id,
        &pre_existing,
        Duration::from_secs(30),
    )?;
    // A shared family ID cannot establish which physical drive appeared.
    confirm_and_flash_uf2_volume(&vol, spec, &image, &digest, opts, stdin, out)
}

fn confirm_and_flash_uf2_volume(
    vol: &Uf2VolumeInfo,
    spec: &BoardSpec,
    image: &[u8],
    digest: &str,
    opts: &SetupOptions,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<()> {
    if !opts.auto {
        let target = vol.root.display().to_string();
        if !confirm_uf2_flash(&target, spec, image.len(), digest, stdin, out)? {
            writeln!(out, "Aborted — no bytes written.")?;
            return Ok(());
        }
    }

    flash_board_and_report(&vol.root, spec, image, digest, out)
}

fn confirm_uf2_flash(
    target: &str,
    spec: &BoardSpec,
    bytes: usize,
    digest: &str,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<bool> {
    write!(
        out,
        "Flash '{}' ({}) with {} ({} KB, sha256 {}...) onto {}? [y/N]: ",
        spec.id,
        spec.name,
        spec.firmware,
        bytes.div_ceil(1024),
        &digest[..12],
        target
    )?;
    out.flush()?;
    let reply = read_line_trimmed(stdin)?;
    Ok(matches!(reply.to_ascii_lowercase().as_str(), "y" | "yes"))
}

fn print_uf2_flash_success(
    vol: &Uf2VolumeInfo,
    spec: &BoardSpec,
    bytes: usize,
    sha256: &str,
    out: &mut dyn Write,
) -> Result<()> {
    let board_id = vol.board_id.as_deref().unwrap_or(DEFAULT_UF2_BOARD_ID);
    writeln!(
        out,
        "Transferred (running version unconfirmed) '{}' onto {} (UF2 {}, {} bytes, sha256 {}).",
        spec.id,
        vol.root.display(),
        board_id,
        bytes,
        &sha256[..12]
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn confirm_and_flash(
    manifest: &BoardManifest,
    port_name: &str,
    spec: &BoardSpec,
    opts: &SetupOptions,
    inventory: Option<&DeviceInventory>,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    expected: Option<&ChipFingerprint>,
) -> Result<()> {
    if spec.flash_method == "rp2040-uf2" {
        let mut uf2_opts = opts.clone();
        uf2_opts.port = Some(port_name.to_string());
        return run_uf2_board_setup(manifest, inventory, &uf2_opts, spec, stdin, out);
    }

    ensure_slip_board(spec)?;
    let super::update::Prepared { image, digest } =
        super::update::prepare(spec, opts.firmware_dir.as_deref(), None)?;

    if !opts.auto {
        warn_if_port_busy(port_name, inventory);
        write!(
            out,
            "Flash '{}' ({}) with {} ({} KB, sha256 {}...) onto {}? [y/N]: ",
            spec.id,
            spec.name,
            spec.firmware,
            image.len().div_ceil(1024),
            &digest[..12],
            port_name
        )?;
        out.flush()?;
        let reply = read_line_trimmed(stdin)?;
        if !matches!(reply.to_ascii_lowercase().as_str(), "y" | "yes") {
            writeln!(out, "Aborted — no bytes written.")?;
            return Ok(());
        }
    }

    if inventory.is_some() {
        writeln!(
            out,
            "Flashing '{}' onto {} via running `suzu serve` ({})...",
            spec.id, port_name, opts.host
        )?;
        let plan = local_plan(inventory, port_name, spec, &digest)?;
        let summary = delegate(
            &opts.host,
            live_target(inventory, port_name),
            Some(&spec.id),
            plan,
        )?;
        writeln!(out, "{summary}")?;
        return Ok(());
    }

    if let Some(fp) = expected {
        return flash_probed_port(port_name, spec, image, &digest, out, fp);
    }
    flash_board_and_report(port_name, spec, &image, &digest, out)
}

fn flash_verified_spec(
    port_name: &str,
    spec: &BoardSpec,
    opts: &SetupOptions,
    out: &mut dyn Write,
    expected: &ChipFingerprint,
) -> Result<()> {
    ensure_slip_board(spec)?;
    let super::update::Prepared { image, digest } =
        super::update::prepare(spec, opts.firmware_dir.as_deref(), None)?;
    flash_probed_port(port_name, spec, image, &digest, out, expected)
}

fn flash_probed_port(
    port: &str,
    spec: &BoardSpec,
    image: Vec<u8>,
    digest: &str,
    out: &mut dyn Write,
    expected: &ChipFingerprint,
) -> Result<()> {
    let (_, verified, bytes) = flash::esp_slip::flash_port_resolved(
        port,
        |actual| {
            if actual != expected || actual.mac_hex.is_none() {
                bail!("cannot verify the same ESP unit after probing");
            }
            Ok((spec, image))
        },
        &mut print_stderr_progress,
    )?;
    print_flash_success(port, spec, &verified, bytes.len(), digest, out)
}

fn flash_board_and_report(
    port_or_vol: impl AsRef<Path>,
    spec: &BoardSpec,
    image: &[u8],
    digest: &str,
    out: &mut dyn Write,
) -> Result<()> {
    let target = port_or_vol.as_ref();
    match flash::flash_board(target, spec, image, &mut print_stderr_progress)? {
        FlashOutcome::EspSlip(fp) => {
            let port_name = target.to_string_lossy();
            print_flash_success(&port_name, spec, &fp, image.len(), digest, out)
        }
        FlashOutcome::Rp2040Uf2(vol) => {
            if vol.uncertain {
                writeln!(
                    out,
                    "UF2 disconnected at completion. Transfer uncertain, check the running version."
                )?;
                return Ok(());
            }
            print_uf2_flash_success(&vol, spec, image.len(), digest, out)
        }
    }
}

fn print_flash_success(
    port_name: &str,
    spec: &BoardSpec,
    fp: &ChipFingerprint,
    bytes: usize,
    sha256: &str,
    out: &mut dyn Write,
) -> Result<()> {
    let mac = fp
        .mac_hex
        .as_deref()
        .map(|m| format!(", MAC {m}"))
        .unwrap_or_default();
    writeln!(
        out,
        "Transferred (running version unconfirmed) '{}' onto {} ({}, {:#010x}{mac}, {} bytes, sha256 {}).",
        spec.id,
        port_name,
        fp.family,
        fp.chip_magic,
        bytes,
        &sha256[..12]
    )?;
    Ok(())
}

fn print_fingerprint_report(
    manifest: &BoardManifest,
    port_name: &str,
    fp: &ChipFingerprint,
    vid_pid: Option<(u16, u16)>,
    out: &mut dyn Write,
) -> Result<()> {
    writeln!(out, "Port:       {port_name}")?;
    writeln!(out, "Silicon:    {} ({:#010x})", fp.family, fp.chip_magic)?;
    if let Some(mac) = &fp.mac_hex {
        writeln!(out, "MAC:        {mac}")?;
    }
    let matches = matching_boards_for_fingerprint(manifest, fp, vid_pid);
    if matches.is_empty() {
        writeln!(out, "Boards:     (no matching board in manifest)")?;
    } else {
        let names: Vec<String> = matches
            .iter()
            .map(|b| format!("{} ({})", b.id, b.name))
            .collect();
        writeln!(out, "Boards:     {}", names.join(", "))?;
    }
    Ok(())
}

fn print_uf2_report(
    manifest: &BoardManifest,
    vol: &Uf2VolumeInfo,
    out: &mut dyn Write,
) -> Result<()> {
    writeln!(out, "Drive:      {}", vol.root.display())?;
    writeln!(out, "Bootloader: UF2 Bootloader")?;
    writeln!(
        out,
        "Model:      {}",
        vol.model.as_deref().unwrap_or("(unknown)")
    )?;
    writeln!(
        out,
        "Board-ID:   {}",
        vol.board_id.as_deref().unwrap_or("(unknown)")
    )?;
    let matches = matching_uf2_boards(manifest, vol.board_id.as_deref());
    if matches.is_empty() {
        writeln!(out, "Boards:     (no matching UF2 board in manifest)")?;
    } else {
        let names: Vec<String> = matches
            .iter()
            .map(|b| format!("{} ({})", b.id, b.name))
            .collect();
        writeln!(out, "Boards:     {}", names.join(", "))?;
    }
    Ok(())
}

fn print_rp2040_serial_probe_report(
    manifest: &BoardManifest,
    port_name: &str,
    vid_pid: (u16, u16),
    uf2_vols: &[Uf2VolumeInfo],
    out: &mut dyn Write,
) -> Result<()> {
    writeln!(out, "Port:       {port_name}")?;
    writeln!(
        out,
        "Device:     RP2040 USB serial device ({:04x}:{:04x})",
        vid_pid.0, vid_pid.1
    )?;
    let matches = manifest.matching_usb(vid_pid.0, vid_pid.1);
    if !matches.is_empty() {
        let names: Vec<String> = matches
            .iter()
            .map(|b| format!("{} ({})", b.id, b.name))
            .collect();
        writeln!(out, "Boards:     {}", names.join(", "))?;
    }
    if let Some(vol) = uf2_vols.first() {
        writeln!(
            out,
            "UF2 Drive:  {} (UF2 Bootloader, Model: {}, Board-ID: {})",
            vol.root.display(),
            vol.model.as_deref().unwrap_or("-"),
            vol.board_id.as_deref().unwrap_or("-")
        )?;
    } else {
        writeln!(
            out,
            "UF2 Drive:  not mounted (for CircuitPython/Arduino/Suzu boards, hold BOOTSEL while plugging in, or run `suzu setup --board rp2040-matrix --port {port_name}`)"
        )?;
    }
    Ok(())
}

fn print_no_ports_help(out: &mut dyn Write) -> Result<()> {
    writeln!(
        out,
        "No supported USB serial devices or RPI-RP2 UF2 drives detected."
    )?;
    writeln!(
        out,
        "Tip: verify your board is plugged in with a data-capable USB cable (or hold BOOTSEL on RP2040), or pass --port <PORT|DRIVE>."
    )?;
    Ok(())
}

fn ensure_slip_board(spec: &BoardSpec) -> Result<()> {
    match spec.flash_method.as_str() {
        "esp-slip" => Ok(()),
        "rp2040-uf2" => bail!(
            "board '{}' ({}) uses UF2 drag-and-drop flashing (copy '{}' to the '{}' USB drive)",
            spec.id,
            spec.name,
            spec.firmware,
            spec.uf2_board_id.as_deref().unwrap_or("RPI-RP2")
        ),
        other => bail!("board '{}' has unsupported flash_method '{other}'", spec.id),
    }
}

fn resolve_board_by_id<'a>(manifest: &'a BoardManifest, id: &str) -> Result<&'a BoardSpec> {
    if let Some(spec) = manifest.by_id(id) {
        return Ok(spec);
    }
    let valid: Vec<&str> = manifest.boards().iter().map(|b| b.id.as_str()).collect();
    bail!("unknown board '{id}' (supported: {})", valid.join(", "))
}

fn expected_uf2_board_id<'a>(
    manifest: &'a BoardManifest,
    board_id: Option<&str>,
) -> Result<&'a str> {
    let Some(id) = board_id else {
        return Ok(DEFAULT_UF2_BOARD_ID);
    };
    let spec = resolve_board_by_id(manifest, id)?;
    rp2040_uf2::required_board_id(spec)
}

fn matching_uf2_boards<'a>(
    manifest: &'a BoardManifest,
    board_id: Option<&str>,
) -> Vec<&'a BoardSpec> {
    manifest
        .boards()
        .iter()
        .filter(|b| b.flash_method == "rp2040-uf2")
        .filter(|b| match (board_id, b.uf2_board_id.as_deref()) {
            (Some(actual), Some(expected)) => actual == expected || actual.starts_with(expected),
            (None, _) => true,
            (Some(_), None) => false,
        })
        .collect()
}

fn resolve_unambiguous_uf2_board(
    manifest: &BoardManifest,
    vid_pid: (u16, u16),
) -> Result<&BoardSpec> {
    let matches: Vec<&BoardSpec> = manifest
        .matching_usb(vid_pid.0, vid_pid.1)
        .into_iter()
        .filter(|b| b.flash_method == "rp2040-uf2")
        .collect();
    match matches.as_slice() {
        [spec] => Ok(*spec),
        [] => bail!(
            "RP2040 USB device ({:04x}:{:04x}) does not match any rp2040-uf2 board in manifest",
            vid_pid.0,
            vid_pid.1
        ),
        many => {
            let ids: Vec<&str> = many.iter().map(|b| b.id.as_str()).collect();
            bail!(
                "RP2040 USB device ({:04x}:{:04x}) matches multiple boards ({}); pass --board explicitly",
                vid_pid.0,
                vid_pid.1,
                ids.join(", ")
            )
        }
    }
}

fn pick_uf2_board_for_volume<'a>(
    manifest: &'a BoardManifest,
    vol: &Uf2VolumeInfo,
    auto: bool,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<&'a BoardSpec> {
    let matches = matching_uf2_boards(manifest, vol.board_id.as_deref());
    match matches.as_slice() {
        [] => bail!(
            "UF2 volume '{}' (Board-ID: {}) does not match any supported board in manifest",
            vol.root.display(),
            vol.board_id.as_deref().unwrap_or("unknown")
        ),
        [spec] => Ok(*spec),
        many => {
            if auto {
                let ids: Vec<&str> = many.iter().map(|b| b.id.as_str()).collect();
                bail!(
                    "UF2 volume '{}' matches multiple boards ({}); pass --board explicitly",
                    vol.root.display(),
                    ids.join(", ")
                );
            }
            pick_from_board_list(many, stdin, out)?
                .ok_or_else(|| anyhow::anyhow!("aborted — no board selected"))
        }
    }
}

fn pick_rp2040_serial_port(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    spec: &BoardSpec,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<String>> {
    let Ok(ports) = scan_ports(manifest, inventory) else {
        return Ok(None);
    };
    let candidates: Vec<DetectedPort> = ports
        .into_iter()
        .filter(|p| p.status != PortStatus::Ignored)
        .filter(|p| {
            p.matching_boards.iter().any(|id| id == &spec.id)
                || p.vid_pid
                    .is_some_and(|(vid, pid)| is_rp2040_vid_pid(manifest, vid, pid))
        })
        .collect();
    match candidates.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some(only.port.clone())),
        many => {
            writeln!(out, "Multiple RP2040 serial ports detected:")?;
            for (idx, p) in many.iter().enumerate() {
                writeln!(
                    out,
                    "  [{}] {:<12} {}",
                    idx + 1,
                    p.port,
                    p.vid_pid_str.as_deref().unwrap_or("-")
                )?;
            }
            Ok(prompt_pick_port(many, stdin, out)?.map(|p| p.port.clone()))
        }
    }
}

fn is_rp2040_vid_pid(manifest: &BoardManifest, vid: u16, pid: u16) -> bool {
    vid == 0x2e8a
        || vid == 0x239a
        || manifest
            .matching_usb(vid, pid)
            .iter()
            .any(|b| b.flash_method == "rp2040-uf2")
}

fn looks_like_volume_path(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.starts_with(r"\\.\") || trimmed.starts_with("/dev/") {
        return false;
    }
    if is_windows_drive_spec(trimmed) || trimmed.starts_with('/') {
        return true;
    }
    Path::new(trimmed).is_dir()
}

fn is_windows_drive_spec(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'\\' || bytes[2] == b'/')
}

fn normalize_volume_path(s: &str) -> PathBuf {
    let trimmed = s.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        PathBuf::from(format!("{trimmed}\\"))
    } else {
        PathBuf::from(trimmed)
    }
}

fn find_port_vid_pid(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
    port_name: &str,
) -> Option<(u16, u16)> {
    if let Ok(ports) = scan_ports(manifest, inventory)
        && let Some(vp) = ports
            .into_iter()
            .find(|p| p.port.eq_ignore_ascii_case(port_name))
            .and_then(|p| p.vid_pid)
    {
        return Some(vp);
    }
    if inventory.is_some() {
        return None;
    }
    let available = super::serial::available_serial_ports().ok()?;
    available.into_iter().find_map(|info| {
        if !info.port_name.eq_ignore_ascii_case(port_name) {
            return None;
        }
        match info.port_type {
            SerialPortType::UsbPort(usb) => Some((usb.vid, usb.pid)),
            _ => None,
        }
    })
}

fn pick_slip_board_for_fingerprint<'a>(
    manifest: &'a BoardManifest,
    fp: &ChipFingerprint,
    vid_pid: Option<(u16, u16)>,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<&'a BoardSpec>> {
    let matches: Vec<&BoardSpec> = matching_boards_for_fingerprint(manifest, fp, vid_pid)
        .into_iter()
        .filter(|b| b.flash_method == "esp-slip")
        .collect();
    match matches.as_slice() {
        [] => bail!(
            "silicon {} ({:#010x}) does not match any supported board in manifest",
            fp.family,
            fp.chip_magic
        ),
        [spec] => Ok(Some(*spec)),
        many => pick_from_board_list(many, stdin, out),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortAction {
    Probe,
    Flash,
    Quit,
}

fn prompt_pick_port<'a>(
    ports: &'a [DetectedPort],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<&'a DetectedPort>> {
    loop {
        write!(out, "Select port [1-{} or q]: ", ports.len())?;
        out.flush()?;
        let line = read_line_trimmed(stdin)?;
        if line.eq_ignore_ascii_case("q") || line.eq_ignore_ascii_case("quit") {
            return Ok(None);
        }
        if let Ok(idx) = line.parse::<usize>()
            && (1..=ports.len()).contains(&idx)
        {
            return Ok(Some(&ports[idx - 1]));
        }
        writeln!(out, "Invalid selection '{line}'.")?;
    }
}

fn prompt_port_action(
    port_name: &str,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<PortAction> {
    writeln!(out, "Action for {port_name}:")?;
    writeln!(out, "  1: Fingerprint chip (probe silicon via ROM)")?;
    writeln!(out, "  2: Flash firmware")?;
    writeln!(out, "  3: Quit")?;
    loop {
        write!(out, "Choice [1-3]: ")?;
        out.flush()?;
        match read_line_trimmed(stdin)?.as_str() {
            "1" => return Ok(PortAction::Probe),
            "2" => return Ok(PortAction::Flash),
            "3" | "q" | "Q" => return Ok(PortAction::Quit),
            other => writeln!(out, "Invalid choice '{other}'.")?,
        }
    }
}

fn pick_board_for_flash<'a>(
    manifest: &'a BoardManifest,
    vid_pid: Option<(u16, u16)>,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<&'a BoardSpec>> {
    let flashable_boards: Vec<&BoardSpec> = manifest
        .boards()
        .iter()
        .filter(|b| matches!(b.flash_method.as_str(), "esp-slip" | "rp2040-uf2"))
        .collect();
    if flashable_boards.is_empty() {
        bail!("no flashable boards defined in manifest");
    }
    let candidates: Vec<&BoardSpec> = if let Some((vid, pid)) = vid_pid {
        let matched: Vec<&BoardSpec> = flashable_boards
            .iter()
            .copied()
            .filter(|b| b.matches_vid_pid(vid, pid))
            .collect();
        if matched.is_empty() {
            flashable_boards
        } else {
            matched
        }
    } else {
        flashable_boards
    };

    if candidates.len() == 1 {
        return Ok(Some(candidates[0]));
    }

    pick_from_board_list(&candidates, stdin, out)
}

fn pick_from_board_list<'a>(
    candidates: &[&'a BoardSpec],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<&'a BoardSpec>> {
    writeln!(out, "Select target board:")?;
    for (idx, b) in candidates.iter().enumerate() {
        writeln!(out, "  [{}] {:<16} {}", idx + 1, b.id, b.name)?;
    }
    loop {
        write!(out, "Board [1-{} or q]: ", candidates.len())?;
        out.flush()?;
        let line = read_line_trimmed(stdin)?;
        if line.eq_ignore_ascii_case("q") || line.eq_ignore_ascii_case("quit") {
            return Ok(None);
        }
        if let Ok(idx) = line.parse::<usize>()
            && (1..=candidates.len()).contains(&idx)
        {
            return Ok(Some(candidates[idx - 1]));
        }
        writeln!(out, "Invalid board choice '{line}'.")?;
    }
}

fn read_line_trimmed(stdin: &mut dyn BufRead) -> Result<String> {
    let mut line = String::new();
    stdin.read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn warn_if_port_busy(port_name: &str, inventory: Option<&DeviceInventory>) {
    let Some(inv) = inventory else {
        return;
    };
    if let Some(dev) = inv
        .devices
        .iter()
        .find(|d| d.kind == DeviceKind::Serial && d.endpoint.eq_ignore_ascii_case(port_name))
    {
        eprintln!(
            "Warning: {port_name} is currently active in `suzu serve` ({} / {}). Stop `suzu serve` first if opening the port fails.",
            dev.id, dev.board
        );
        return;
    }
    if let Some(port) = inv
        .ports
        .iter()
        .find(|p| p.port.eq_ignore_ascii_case(port_name) && p.status == PortStatus::Busy)
    {
        eprintln!(
            "Warning: {port_name} is reported busy by `suzu serve` ({}).",
            port.detail.as_deref().unwrap_or("busy")
        );
    }
}

fn scan_ports(
    manifest: &BoardManifest,
    inventory: Option<&DeviceInventory>,
) -> Result<Vec<DetectedPort>> {
    let available =
        super::serial::available_serial_ports().context("failed to enumerate serial ports")?;
    let mut out = Vec::new();
    for info in available {
        let SerialPortType::UsbPort(usb) = info.port_type else {
            continue;
        };
        let matching: Vec<String> = manifest
            .matching_usb(usb.vid, usb.pid)
            .into_iter()
            .map(|b| b.id.clone())
            .collect();
        let inv_port = inventory.and_then(|inv| {
            inv.ports
                .iter()
                .find(|p| p.port.eq_ignore_ascii_case(&info.port_name))
        });
        let inv_dev = inventory.and_then(|inv| {
            inv.devices.iter().find(|d| {
                d.kind == DeviceKind::Serial && d.endpoint.eq_ignore_ascii_case(&info.port_name)
            })
        });

        if matching.is_empty() && inv_port.is_none() && inv_dev.is_none() {
            continue;
        }

        let (status, detail) = if let Some(dev) = inv_dev {
            (
                PortStatus::Live,
                Some(format!("live in suzu serve: {} ({})", dev.id, dev.board)),
            )
        } else if let Some(p) = inv_port {
            (p.status, p.detail.clone())
        } else {
            (PortStatus::Candidate, usb.product)
        };

        out.push(DetectedPort {
            port: info.port_name,
            vid_pid: Some((usb.vid, usb.pid)),
            vid_pid_str: Some(format!("{:04x}:{:04x}", usb.vid, usb.pid)),
            status,
            matching_boards: matching,
            detail,
        });
    }
    Ok(out)
}

fn live_target<'a>(inventory: Option<&'a DeviceInventory>, port: &'a str) -> &'a str {
    inventory
        .and_then(|inv| {
            inv.devices
                .iter()
                .find(|d| d.kind == super::DeviceKind::Serial && d.endpoint == port)
        })
        .map_or(port, |d| &d.id)
}

fn percent_encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn target_token(inventory: Option<&DeviceInventory>, port: &str) -> Result<String> {
    inventory
        .and_then(|inv| inv.targets.get(port))
        .cloned()
        .context("missing target generation; refresh inventory or upgrade the daemon")
}

fn local_plan(
    inventory: Option<&DeviceInventory>,
    port: &str,
    spec: &BoardSpec,
    digest: &str,
) -> Result<super::FlashPlan> {
    Ok(super::FlashPlan {
        token: target_token(inventory, port)?,
        images: std::collections::BTreeMap::from([(
            spec.id.clone(),
            super::Approval::new(spec, digest),
        )]),
    })
}

fn daemon_plan(
    host: &str,
    target: &str,
    inventory: Option<&DeviceInventory>,
    port: &str,
) -> Result<super::FlashPlan> {
    let expected = target_token(inventory, port)?;
    let encoded = percent_encode_path_segment(target);
    let (code, body) = crate::http_client::request(
        host,
        "GET",
        &format!("/api/v1/devices/{encoded}/flash"),
        "",
        "application/json",
        Duration::from_secs(5),
        Duration::from_secs(10),
    )?;
    if code != 200 {
        bail!("no verified firmware selection from daemon ({code}): {body}");
    }
    let plan: super::FlashPlan = serde_json::from_str(&body)?;
    if plan.token != expected || plan.images.is_empty() {
        bail!("target changed; run setup again");
    }
    Ok(plan)
}

fn delegate(
    host: &str,
    target: &str,
    board: Option<&str>,
    plan: super::FlashPlan,
) -> Result<String> {
    let body = serde_json::json!({"board":board,"plan":plan}).to_string();
    let encoded = percent_encode_path_segment(target);
    let (code, resp_body) = crate::http_client::request(
        host,
        "POST",
        &format!("/api/v1/devices/{encoded}/flash/verified"),
        &body,
        "application/json",
        Duration::from_secs(5),
        Duration::from_secs(120),
    )?;
    let trimmed = resp_body.trim();
    if !(200..300).contains(&code) {
        let msg = trimmed.strip_prefix("err ").unwrap_or(trimmed);
        bail!("{msg}");
    }
    Ok(trimmed.to_string())
}

enum Authority {
    Daemon(DeviceInventory),
    Direct(std::net::TcpListener),
}

impl Authority {
    fn inventory(&self, opts: &SetupOptions) -> Result<Option<&DeviceInventory>> {
        Ok(match self {
            Authority::Direct(_reservation) => None,
            Authority::Daemon(inv) => {
                anyhow::ensure!(
                    opts.devices_dir.is_none() && opts.firmware_dir.is_none(),
                    "local firmware overrides cannot bypass the running service; configure its packs or stop it first"
                );
                Some(inv)
            }
        })
    }
}
fn execution_authority(host: &str) -> Result<Authority> {
    let addr = host.trim_start_matches("http://").trim_end_matches('/');
    let addr = addr
        .strip_prefix("localhost:")
        .map_or_else(|| addr.to_owned(), |p| format!("127.0.0.1:{p}"));
    let socket = addr
        .parse::<std::net::SocketAddr>()
        .context("setup requires a numeric loopback address or localhost")?;
    anyhow::ensure!(
        socket.ip().is_loopback() && socket.port() != 0,
        "setup requires a loopback service endpoint"
    );
    let result = crate::http_client::request(
        &addr,
        "GET",
        "/api/v1/devices",
        "",
        "text/plain",
        Duration::from_secs(3),
        Duration::from_secs(3),
    );
    resolve_authority(socket, result)
}

fn resolve_authority(
    socket: std::net::SocketAddr,
    result: Result<(u16, String)>,
) -> Result<Authority> {
    match result {
        Ok((200, body)) => Ok(Authority::Daemon(
            serde_json::from_str(&body)
                .context("invalid Suzu inventory, refusing direct access")?,
        )),
        Ok((code, _)) => bail!("inventory returned HTTP {code}, refusing direct access"),
        Err(err)
            if err
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused) =>
        {
            let reservation = std::net::TcpListener::bind(socket)
                .context("service endpoint changed while acquiring setup ownership")?;
            Ok(Authority::Direct(reservation))
        }
        Err(err) => Err(err.context("cannot establish service ownership, refusing direct access")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::flash::{CHIP_MAGIC_ESP32, CHIP_MAGIC_ESP8266, ChipFamily};

    #[test]
    fn resolves_unambiguous_slip_board_even_when_usb_bridge_is_shared() {
        let manifest = BoardManifest::embedded();
        // 10c4:ea60 (CP2102) matches both esp8266-oled and esp32-tdisplay in boards.toml;
        // silicon magic disambiguates them cleanly.
        let cp2102 = Some((0x10c4, 0xea60));
        let esp8266_fp = ChipFingerprint {
            family: ChipFamily::Esp8266,
            chip_magic: CHIP_MAGIC_ESP8266,
            mac_hex: Some("18:fe:34:11:22:33".into()),
        };
        let resolved8266 = resolve_unambiguous_slip_board(&manifest, &esp8266_fp, cp2102).unwrap();
        assert_eq!(resolved8266.id, "esp8266-oled");

        let esp32_fp = ChipFingerprint {
            family: ChipFamily::Esp32,
            chip_magic: CHIP_MAGIC_ESP32,
            mac_hex: None,
        };
        let resolved32 = resolve_unambiguous_slip_board(&manifest, &esp32_fp, cp2102).unwrap();
        assert_eq!(resolved32.id, "esp32-tdisplay");

        let unknown_fp = ChipFingerprint {
            family: ChipFamily::Unknown(0xDEAD_BEEF),
            chip_magic: 0xDEAD_BEEF,
            mac_hex: None,
        };
        assert!(resolve_unambiguous_slip_board(&manifest, &unknown_fp, cp2102).is_err());
    }

    #[test]
    fn interactive_prompt_parses_port_and_action_choices() {
        let ports = vec![DetectedPort {
            port: "COM99".into(),
            vid_pid: Some((0x1a86, 0x7523)),
            vid_pid_str: Some("1a86:7523".into()),
            status: PortStatus::Candidate,
            matching_boards: vec!["esp8266-oled".into()],
            detail: None,
        }];
        let mut input = std::io::Cursor::new(b"1\n1\n");
        let mut out = Vec::new();
        let picked = prompt_pick_port(&ports, &mut input, &mut out)
            .unwrap()
            .unwrap();
        assert_eq!(picked.port, "COM99");
        let action = prompt_port_action(&picked.port, &mut input, &mut out).unwrap();
        assert_eq!(action, PortAction::Probe);
    }

    #[test]
    fn volume_path_detection_distinguishes_drives_and_serial_ports() {
        assert!(looks_like_volume_path(r"E:\"));
        assert!(looks_like_volume_path("G:"));
        assert!(looks_like_volume_path("/Volumes/RPI-RP2"));
        assert!(looks_like_volume_path("/media/user/RPI-RP2"));
        assert_eq!(normalize_volume_path("G:"), PathBuf::from(r"G:\"));

        assert!(!looks_like_volume_path("COM22"));
        assert!(!looks_like_volume_path(r"\\.\COM22"));
        assert!(!looks_like_volume_path("/dev/ttyACM0"));
        assert!(!looks_like_volume_path(""));
    }

    #[test]
    fn probe_uf2_volume_path_reports_bootloader_model_and_board_id() {
        let manifest = BoardManifest::embedded();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n",
        )
        .unwrap();

        let mut out = Vec::new();
        probe_uf2_volume_path(&manifest, dir.path(), None, &mut out).unwrap();
        let report = String::from_utf8(out).unwrap();
        assert!(report.contains("UF2 Bootloader"));
        assert!(report.contains("Raspberry Pi RP2"));
        assert!(report.contains("RPI-RP2"));
        assert!(report.contains("rp2040-matrix"));
    }

    #[test]
    fn rp2040_serial_probe_report_mentions_device_and_bootsel_instructions() {
        let manifest = BoardManifest::embedded();
        let mut out = Vec::new();
        print_rp2040_serial_probe_report(&manifest, "COM22", (0x2e8a, 0x0005), &[], &mut out)
            .unwrap();
        let report = String::from_utf8(out).unwrap();
        assert!(report.contains("RP2040 USB serial device"));
        assert!(report.contains("2e8a:0005"));
        assert!(report.contains("BOOTSEL"));
        assert!(report.contains("not mounted"));
    }

    #[test]
    fn new_drive_during_confirmation_invalidates_serial_boot() {
        let old = std::collections::HashSet::new();
        assert!(check_mount_baseline(&old, &[]).is_ok());
        let other = Uf2VolumeInfo {
            root: "other".into(),
            model: None,
            board_id: Some("RPI-RP2".into()),
            uncertain: false,
        };
        assert!(check_mount_baseline(&old, &[other]).is_err());
    }

    #[test]
    fn bulk_setup_skips_implicit_serial_boot_and_rejects_empty_family() {
        let manifest = BoardManifest::embedded();
        let opts = SetupOptions {
            auto: true,
            probe_only: false,
            port: None,
            board: None,
            firmware_dir: None,
            devices_dir: None,
            host: "localhost".into(),
        };
        let ports = [DetectedPort {
            port: "FAKE".into(),
            vid_pid: Some((0x2e8a, 10)),
            vid_pid_str: None,
            status: PortStatus::Candidate,
            matching_boards: vec![],
            detail: None,
        }];
        let mut output = Vec::new();
        run_auto_all(&manifest, None, &opts, &ports, &mut output).unwrap();
        assert!(String::from_utf8(output).unwrap().contains("--port FAKE"));
        let mut spec = manifest.by_id("rp2040-matrix").unwrap().clone();
        for id in [None, Some(" ".into())] {
            spec.uf2_board_id = id;
            assert!(rp2040_uf2::required_board_id(&spec).is_err());
        }
    }

    #[test]
    fn uf2_board_setup_flashes_temp_volume_path_with_valid_image() {
        let manifest = BoardManifest::embedded();
        let spec = manifest.by_id("rp2040-matrix").unwrap();

        let fw_dir = tempfile::tempdir().unwrap();
        let uf2_bytes = flash::load_firmware_bytes(spec, None).unwrap();
        std::fs::write(fw_dir.path().join(&spec.firmware), &uf2_bytes).unwrap();

        let vol_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            vol_dir.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n",
        )
        .unwrap();

        let opts = SetupOptions {
            auto: true,
            probe_only: false,
            port: Some(vol_dir.path().display().to_string()),
            board: Some("rp2040-matrix".into()),
            firmware_dir: Some(fw_dir.path().to_path_buf()),
            devices_dir: None,
            host: "127.0.0.1:7899".into(),
        };
        let mut stdin = io::Cursor::new(Vec::<u8>::new());
        let mut out = Vec::new();
        run_uf2_board_setup(&manifest, None, &opts, spec, &mut stdin, &mut out).unwrap();

        let output_text = String::from_utf8(out).unwrap();
        assert!(output_text.contains("Transferred (running version unconfirmed) 'rp2040-matrix'"));
        assert_eq!(
            std::fs::read(vol_dir.path().join(&spec.firmware)).unwrap(),
            uf2_bytes
        );
    }

    #[test]
    fn interactive_slip_picker_uses_fingerprint_before_selection() {
        let manifest = BoardManifest::embedded();
        let cp2102 = Some((0x10c4, 0xea60));
        let esp8266_fp = ChipFingerprint {
            family: ChipFamily::Esp8266,
            chip_magic: CHIP_MAGIC_ESP8266,
            mac_hex: Some("18:fe:34:11:22:33".into()),
        };
        let mut stdin = io::Cursor::new(Vec::<u8>::new());
        let mut out = Vec::new();
        let picked =
            pick_slip_board_for_fingerprint(&manifest, &esp8266_fp, cp2102, &mut stdin, &mut out)
                .unwrap()
                .unwrap();
        assert_eq!(picked.id, "esp8266-oled");
        assert_eq!(picked.flash_method, "esp-slip");

        let esp32_fp = ChipFingerprint {
            family: ChipFamily::Esp32,
            chip_magic: CHIP_MAGIC_ESP32,
            mac_hex: Some("24:6f:28:aa:bb:cc".into()),
        };
        let picked32 =
            pick_slip_board_for_fingerprint(&manifest, &esp32_fp, None, &mut stdin, &mut out)
                .unwrap()
                .unwrap();
        assert_eq!(picked32.id, "esp32-tdisplay");
        assert_eq!(picked32.flash_method, "esp-slip");
        assert!(ensure_slip_board(picked32).is_ok());

        let rp2040 = manifest.by_id("rp2040-matrix").unwrap();
        assert!(ensure_slip_board(rp2040).is_err());
    }

    #[test]
    fn daemon_flash_delegation_encodes_ports_and_payloads() {
        assert_eq!(
            percent_encode_path_segment("/dev/ttyACM0"),
            "%2Fdev%2FttyACM0"
        );
        assert_eq!(percent_encode_path_segment("COM20"), "COM20");
        assert!(target_token(None, "COM20").is_err());

        let inv = DeviceInventory {
            targets: Default::default(),
            updates: vec![],
            devices: vec![],
            ports: vec![],
        };
        let opts_default = SetupOptions {
            auto: true,
            probe_only: false,
            port: None,
            board: None,
            firmware_dir: None,
            devices_dir: None,
            host: "127.0.0.1:7899".into(),
        };
        let authority = Authority::Daemon(inv);
        assert!(authority.inventory(&opts_default).unwrap().is_some());

        let mut opts_custom_fw = opts_default.clone();
        opts_custom_fw.firmware_dir = Some(PathBuf::from("fw"));
        assert!(authority.inventory(&opts_custom_fw).is_err());
    }
    #[test]
    fn uncertain_inventory_never_permits_direct_access() {
        for reply in [
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{",
            "HTTP/1.1 503 Busy\r\n\r\n",
            "",
        ] {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = server.local_addr().unwrap();
            let peer = std::thread::spawn(move || {
                use std::io::Read;
                let (mut s, _) = server.accept().unwrap();
                let _ = s.read(&mut [0; 1024]);
                let _ = s.write_all(reply.as_bytes());
            });
            assert!(execution_authority(&addr.to_string()).is_err());
            peer.join().unwrap();
        }
    }

    #[test]
    fn only_refusal_can_reserve_direct_setup_exclusively() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = free.local_addr().unwrap();
        drop(free);
        let probe = |kind: std::io::ErrorKind| {
            resolve_authority(addr, Err(std::io::Error::from(kind).into()))
        };
        assert!(probe(std::io::ErrorKind::TimedOut).is_err());
        let direct = probe(std::io::ErrorKind::ConnectionRefused).unwrap();
        assert!(matches!(direct, Authority::Direct(_)));
        assert!(probe(std::io::ErrorKind::ConnectionRefused).is_err());
        drop(direct);
        assert!(probe(std::io::ErrorKind::ConnectionRefused).is_ok());
    }
}
