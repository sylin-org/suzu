//! Device bounded context — board manifest, device lifecycle, active handlers,
//! serial/pulse devices, and safe silicon-fingerprinted flashing.
//!
//! Zero dependencies on `snapshot`, `sensor`, `ingest`, or `composer`.

pub mod flash;
pub mod manifest;
pub mod protocol;
pub mod pulse;
pub mod serial;
pub mod setup;
pub mod validate;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, broadcast, mpsc, watch};

use self::flash::{
    FlashOutcome, esp_slip, load_firmware_bytes, rp2040_uf2, sha256_hex, verify_fingerprint,
};
use self::manifest::{BoardManifest, BoardSpec, Capabilities};
use self::protocol::DeviceFrame;
use self::setup::resolve_unambiguous_slip_board;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Serial,
    Pulse,
    Web,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub id: String,
    pub board: String,
    pub fw_version: String,
    pub kind: DeviceKind,
    pub endpoint: String,
    pub capabilities: Capabilities,
    pub update_available: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PortStatus {
    Live,
    Candidate,
    Busy,
    Updating,
    Ignored,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortSummary {
    pub port: String,
    pub vid_pid: Option<String>,
    pub status: PortStatus,
    pub matching_boards: Vec<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInventory {
    pub devices: Vec<DeviceSummary>,
    pub ports: Vec<PortSummary>,
}

/// Handle passed from `device` to `composer` whenever a device becomes active.
#[derive(Debug, Clone)]
pub struct ActiveDevice {
    pub id: String,
    pub capabilities: Capabilities,
    pub tx: mpsc::Sender<DeviceFrame>,
}

/// Device-initiated config preference reported over serial (e.g. physical button press).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceConfigEvent {
    pub chip_id: String,
    pub key: String,
    pub value: String,
}

struct RegisteredDevice {
    summary: DeviceSummary,
    handle: ActiveDevice,
}

struct SerialWorkerEntry {
    id: u64,
    cancel_tx: watch::Sender<bool>,
}

struct Inner {
    devices: BTreeMap<String, RegisteredDevice>,
    virtual_devices: BTreeMap<String, DeviceSummary>,
    ports: BTreeMap<String, PortSummary>,
    leased_ports: BTreeSet<String>,
    updating_ports: BTreeSet<String>,
    attempted_updates: HashSet<(String, String)>,
    serial_workers: BTreeMap<String, SerialWorkerEntry>,
    next_worker_id: u64,
}

/// Exclusive lease for a serial port (used while flashing).
/// Cancels any active serial worker on that port, prevents discovery from
/// reopening it, and releases the lease automatically on drop.
pub struct PortLease {
    port: String,
    manager: DeviceManager,
}

impl PortLease {
    pub fn port(&self) -> &str {
        &self.port
    }
}

impl std::fmt::Debug for PortLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortLease")
            .field("port", &self.port)
            .finish()
    }
}

impl Drop for PortLease {
    fn drop(&mut self) {
        self.manager.release_port_lease(&self.port);
    }
}

pub(crate) struct SerialWorkerGuard {
    port: String,
    id: u64,
    manager: DeviceManager,
}

impl Drop for SerialWorkerGuard {
    fn drop(&mut self) {
        let mut guard = self.manager.inner.lock().expect("device lock poisoned");
        if guard
            .serial_workers
            .get(&self.port)
            .is_some_and(|entry| entry.id == self.id)
        {
            guard.serial_workers.remove(&self.port);
        }
    }
}

/// Owns the embedded board manifest, port inventory, and active device handles.
#[derive(Clone)]
pub struct DeviceManager {
    manifest: Arc<BoardManifest>,
    inner: Arc<Mutex<Inner>>,
    flash_lock: Arc<Semaphore>,
    attached_tx: broadcast::Sender<ActiveDevice>,
    inventory_tx: broadcast::Sender<()>,
    device_cfg_tx: broadcast::Sender<DeviceConfigEvent>,
}

impl DeviceManager {
    pub fn new(manifest: BoardManifest) -> Self {
        let (attached_tx, _) = broadcast::channel(64);
        let (inventory_tx, _) = broadcast::channel(64);
        let (device_cfg_tx, _) = broadcast::channel(64);
        Self {
            manifest: Arc::new(manifest),
            inner: Arc::new(Mutex::new(Inner {
                devices: BTreeMap::new(),
                virtual_devices: BTreeMap::new(),
                ports: BTreeMap::new(),
                leased_ports: BTreeSet::new(),
                updating_ports: BTreeSet::new(),
                attempted_updates: HashSet::new(),
                serial_workers: BTreeMap::new(),
                next_worker_id: 1,
            })),
            flash_lock: Arc::new(Semaphore::new(1)),
            attached_tx,
            inventory_tx,
            device_cfg_tx,
        }
    }

    pub fn manifest(&self) -> &BoardManifest {
        &self.manifest
    }

    /// Subscribe to newly attached device handles (consumed by `composer`).
    pub fn subscribe_attached(&self) -> broadcast::Receiver<ActiveDevice> {
        self.attached_tx.subscribe()
    }

    /// Subscribe to inventory changes (live device attach/detach or port scan updates).
    pub fn subscribe_inventory(&self) -> broadcast::Receiver<()> {
        self.inventory_tx.subscribe()
    }

    /// Subscribe to device-initiated config changes (e.g. physical button presses).
    pub fn subscribe_device_config(&self) -> broadcast::Receiver<DeviceConfigEvent> {
        self.device_cfg_tx.subscribe()
    }

    /// Broadcast a device-initiated config preference (`cfg.rotation`, `cfg.face`, etc.).
    pub fn report_device_config(&self, chip_id: String, key: String, value: String) {
        let _ = self.device_cfg_tx.send(DeviceConfigEvent {
            chip_id,
            key,
            value,
        });
    }

    /// Register an active device handler and return the receiver where `composer`
    /// will deliver rate-quantized `DeviceFrame`s.
    pub fn attach_serial(
        &self,
        id: String,
        board: String,
        fw_version: String,
        endpoint: String,
        capabilities: Capabilities,
    ) -> mpsc::Receiver<DeviceFrame> {
        let kind = DeviceKind::Serial;
        let (tx, rx) = mpsc::channel(32);
        let update_available = self
            .manifest
            .by_id(&board)
            .filter(|spec| manifest::semver_is_older(&fw_version, &spec.firmware_version))
            .map(|spec| spec.firmware_version.clone());

        let summary = DeviceSummary {
            id: id.clone(),
            board,
            fw_version,
            kind,
            endpoint,
            capabilities: capabilities.clone(),
            update_available,
        };
        let handle = ActiveDevice {
            id: id.clone(),
            capabilities,
            tx,
        };

        {
            let mut guard = self.inner.lock().expect("device lock poisoned");
            if let Some(port) = guard.ports.get_mut(&summary.endpoint) {
                port.status = PortStatus::Live;
                port.detail = Some(format!("{} ({})", summary.id, summary.board));
            }
            guard.devices.insert(
                id,
                RegisteredDevice {
                    summary,
                    handle: handle.clone(),
                },
            );
        }
        let _ = self.attached_tx.send(handle);
        let _ = self.inventory_tx.send(());
        rx
    }

    pub fn detach(&self, id: &str) {
        let removed = {
            let mut guard = self.inner.lock().expect("device lock poisoned");
            if let Some(dev) = guard.devices.remove(id) {
                if dev.summary.kind == DeviceKind::Serial
                    && !guard.leased_ports.contains(&dev.summary.endpoint)
                    && let Some(port) = guard.ports.get_mut(&dev.summary.endpoint)
                {
                    port.status = PortStatus::Candidate;
                    port.detail = None;
                }
                true
            } else {
                false
            }
        };
        if removed {
            let _ = self.inventory_tx.send(());
        }
    }

    pub fn active_handles(&self) -> Vec<ActiveDevice> {
        let guard = self.inner.lock().expect("device lock poisoned");
        guard.devices.values().map(|d| d.handle.clone()).collect()
    }

    pub fn update_ports(&self, ports: Vec<PortSummary>) {
        let mut guard = self.inner.lock().expect("device lock poisoned");
        guard.ports = ports.into_iter().map(|p| (p.port.clone(), p)).collect();
        drop(guard);
        let _ = self.inventory_tx.send(());
    }

    pub fn inventory(&self) -> DeviceInventory {
        let guard = self.inner.lock().expect("device lock poisoned");
        DeviceInventory {
            devices: guard
                .devices
                .values()
                .map(|d| d.summary.clone())
                .chain(guard.virtual_devices.values().cloned())
                .collect(),
            ports: guard.ports.values().cloned().collect(),
        }
    }

    pub async fn identify(&self, id: &str) -> Result<(), &'static str> {
        let tx = {
            let guard = self.inner.lock().expect("device lock poisoned");
            guard.devices.get(id).map(|d| d.handle.tx.clone())
        }
        .ok_or("device not found")?;
        tx.send(DeviceFrame::Id)
            .await
            .map_err(|_| "device disconnected")
    }

    /// SSE clients consume snapshots directly and never have a serial queue.
    pub fn attach_virtual(&self, summary: DeviceSummary) {
        debug_assert_ne!(summary.kind, DeviceKind::Serial);
        self.inner
            .lock()
            .expect("device lock poisoned")
            .virtual_devices
            .insert(summary.id.clone(), summary);
        let _ = self.inventory_tx.send(());
    }

    pub fn detach_virtual(&self, id: &str) {
        self.inner
            .lock()
            .expect("device lock poisoned")
            .virtual_devices
            .remove(id);
        let _ = self.inventory_tx.send(());
    }

    /// Borrow exclusive access to a serial port (e.g. for flashing).
    /// Cancels any active serial worker on that port, blocks discovery from
    /// reopening it while leased, and releases the lease on `Drop`.
    pub fn borrow_port(&self, port: &str) -> Result<PortLease, &'static str> {
        let port = port.trim();
        if port.is_empty() {
            return Err("port name cannot be empty");
        }
        {
            let mut guard = self.inner.lock().expect("device lock poisoned");
            if guard.leased_ports.contains(port) {
                return Err("port is already leased");
            }
            guard.leased_ports.insert(port.to_string());
            if let Some(worker) = guard.serial_workers.get(port) {
                let _ = worker.cancel_tx.send(true);
            }
            if let Some(summary) = guard.ports.get_mut(port) {
                summary.status = PortStatus::Busy;
                summary.detail = Some("leased for flashing".into());
            }
        }
        let _ = self.inventory_tx.send(());
        Ok(PortLease {
            port: port.to_string(),
            manager: self.clone(),
        })
    }

    fn release_port_lease(&self, port: &str) {
        let removed = {
            let mut guard = self.inner.lock().expect("device lock poisoned");
            let removed = guard.leased_ports.remove(port);
            let was_updating = guard.updating_ports.remove(port);
            if removed
                && let Some(summary) = guard.ports.get_mut(port)
                && (summary.status == PortStatus::Updating
                    || (summary.status == PortStatus::Busy
                        && summary.detail.as_deref() == Some("leased for flashing"))
                    || was_updating)
            {
                summary.status = PortStatus::Candidate;
                summary.detail = None;
            }
            removed
        };
        if removed {
            let _ = self.inventory_tx.send(());
        }
    }

    fn mark_port_updating(&self, port: &str) {
        {
            let mut guard = self.inner.lock().expect("device lock poisoned");
            guard.updating_ports.insert(port.to_string());
            if let Some(summary) = guard.ports.get_mut(port) {
                summary.status = PortStatus::Updating;
                summary.detail = Some("updating firmware...".into());
            } else {
                guard.ports.insert(
                    port.to_string(),
                    PortSummary {
                        port: port.to_string(),
                        vid_pid: None,
                        status: PortStatus::Updating,
                        matching_boards: Vec::new(),
                        detail: Some("updating firmware...".into()),
                    },
                );
            }
        }
        let _ = self.inventory_tx.send(());
    }

    /// Claim a single auto-update attempt for `(chip_id, target_version)` in this daemon run.
    /// Returns `true` at most once per pair to prevent infinite flash loops.
    pub fn try_claim_auto_update(&self, chip_id: &str, target_version: &str) -> bool {
        let mut guard = self.inner.lock().expect("device lock poisoned");
        guard
            .attempted_updates
            .insert((chip_id.to_string(), target_version.to_string()))
    }

    pub fn update_available_for(&self, id: &str) -> Option<String> {
        let guard = self.inner.lock().expect("device lock poisoned");
        guard
            .devices
            .get(id)
            .and_then(|d| d.summary.update_available.clone())
    }

    /// Flash a target (`chip-id` of a live serial device, or serial port name) with
    /// silicon-verified firmware, serialized via `flash_lock` and an exclusive `PortLease`.
    pub async fn flash_target(
        &self,
        target: &str,
        board_override: Option<&str>,
        firmware_dir: Option<&Path>,
    ) -> Result<String, String> {
        let _permit = self
            .flash_lock
            .acquire()
            .await
            .map_err(|_| "flash lock closed".to_string())?;

        if let Some(board_id) = board_override
            && self.manifest.by_id(board_id).is_none()
        {
            return Err(format!("unknown board '{board_id}'"));
        }

        let port = self
            .resolve_port_for_target(target)
            .ok_or_else(|| format!("target '{target}' did not resolve to a serial port"))?;

        let (live_board, live_tx, vid_pid) = {
            let guard = self.inner.lock().expect("device lock poisoned");
            let live = guard
                .devices
                .values()
                .find(|d| d.summary.kind == DeviceKind::Serial && d.summary.endpoint == port)
                .map(|d| (d.summary.board.clone(), d.handle.tx.clone()));
            let vid_pid = guard
                .ports
                .get(&port)
                .and_then(|p| p.vid_pid.as_deref())
                .and_then(parse_vid_pid_str);
            match live {
                Some((b, tx)) => (Some(b), Some(tx), vid_pid),
                None => (None, None, vid_pid),
            }
        };

        let is_rp2040 = if let Some(board_id) = board_override {
            self.manifest
                .by_id(board_id)
                .is_some_and(|s| s.flash_method == "rp2040-uf2")
        } else if let Some(board_id) = live_board.as_deref()
            && let Some(spec) = self.manifest.by_id(board_id)
        {
            spec.flash_method == "rp2040-uf2"
        } else if let Some((vid, pid)) = vid_pid {
            vid == 0x2e8a
                || vid == 0x239a
                || self
                    .manifest
                    .matching_usb(vid, pid)
                    .iter()
                    .any(|b| b.flash_method == "rp2040-uf2")
        } else {
            false
        };

        let was_live_rp2040 = is_rp2040 && live_tx.is_some();
        // Snapshot pre-existing UF2 mounts BEFORE triggering bootloader so we never
        // accidentally overwrite a different RP2040 that was already mounted in BOOTSEL.
        let pre_existing_uf2: HashSet<PathBuf> = if is_rp2040 {
            let expected_id = board_override
                .or(live_board.as_deref())
                .and_then(|id| self.manifest.by_id(id))
                .and_then(|s| s.uf2_board_id.as_deref())
                .unwrap_or(rp2040_uf2::DEFAULT_UF2_BOARD_ID);
            rp2040_uf2::find_uf2_volumes(expected_id)
                .into_iter()
                .map(|v| v.root)
                .collect()
        } else {
            HashSet::new()
        };
        if was_live_rp2040 && let Some(tx) = live_tx {
            let _ = tx.send(DeviceFrame::Boot).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        let _lease = self.borrow_port(&port).map_err(str::to_string)?;
        self.mark_port_updating(&port);

        let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut waited_for_worker = false;
        while self.has_serial_worker(&port) && tokio::time::Instant::now() < wait_deadline {
            waited_for_worker = true;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if waited_for_worker {
            // Let Windows USB-serial drivers (notably CH340) finish handle teardown.
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        let manifest = self.manifest.clone();
        let port_owned = port.clone();
        let board_owned = board_override.map(str::to_string);
        let dir_owned: Option<PathBuf> = firmware_dir.map(Path::to_path_buf);

        tokio::task::spawn_blocking(move || {
            flash_target_blocking(
                &manifest,
                &port_owned,
                board_owned.as_deref(),
                live_board.as_deref(),
                vid_pid,
                dir_owned.as_deref(),
                is_rp2040,
                was_live_rp2040,
                &pre_existing_uf2,
            )
        })
        .await
        .map_err(|e| format!("flash task panicked: {e}"))?
    }

    /// Resolve a target identifier (`chip-id` of a live serial device, known port,
    /// or port-shaped name such as `COM12` / `/dev/ttyUSB0`) to a serial port name.
    pub fn resolve_port_for_target(&self, target: &str) -> Option<String> {
        let target = target.trim();
        if target.is_empty() {
            return None;
        }
        let guard = self.inner.lock().expect("device lock poisoned");
        if let Some(dev) = guard.devices.get(target) {
            return (dev.summary.kind == DeviceKind::Serial).then(|| dev.summary.endpoint.clone());
        }
        if guard.ports.contains_key(target) || looks_like_port_name(target) {
            return Some(target.to_string());
        }
        None
    }

    pub(crate) fn is_port_leased(&self, port: &str) -> bool {
        let guard = self.inner.lock().expect("device lock poisoned");
        guard.leased_ports.contains(port)
    }

    pub(crate) fn is_port_updating(&self, port: &str) -> bool {
        let guard = self.inner.lock().expect("device lock poisoned");
        guard.updating_ports.contains(port)
    }

    pub(crate) fn has_serial_worker(&self, port: &str) -> bool {
        let guard = self.inner.lock().expect("device lock poisoned");
        guard.serial_workers.contains_key(port)
    }

    pub(crate) fn live_serial_device_on_port(&self, port: &str) -> Option<(String, String)> {
        let guard = self.inner.lock().expect("device lock poisoned");
        guard
            .devices
            .values()
            .find(|d| d.summary.kind == DeviceKind::Serial && d.summary.endpoint == port)
            .map(|d| (d.summary.id.clone(), d.summary.board.clone()))
    }

    pub(crate) fn try_start_serial_worker(
        &self,
        port: &str,
    ) -> Option<(SerialWorkerGuard, watch::Receiver<bool>)> {
        let mut guard = self.inner.lock().expect("device lock poisoned");
        if guard.leased_ports.contains(port) || guard.serial_workers.contains_key(port) {
            return None;
        }
        let id = guard.next_worker_id;
        guard.next_worker_id += 1;
        let (cancel_tx, cancel_rx) = watch::channel(false);
        guard
            .serial_workers
            .insert(port.to_string(), SerialWorkerEntry { id, cancel_tx });
        Some((
            SerialWorkerGuard {
                port: port.to_string(),
                id,
                manager: self.clone(),
            },
            cancel_rx,
        ))
    }
}

fn parse_vid_pid_str(s: &str) -> Option<(u16, u16)> {
    let (v, p) = s.split_once(':')?;
    let vid = u16::from_str_radix(v.trim(), 16).ok()?;
    let pid = u16::from_str_radix(p.trim(), 16).ok()?;
    Some((vid, pid))
}

#[allow(clippy::too_many_arguments)]
fn flash_target_blocking(
    manifest: &BoardManifest,
    port: &str,
    board_override: Option<&str>,
    live_board: Option<&str>,
    vid_pid: Option<(u16, u16)>,
    firmware_dir: Option<&Path>,
    is_rp2040: bool,
    was_live_rp2040: bool,
    pre_existing_uf2: &HashSet<PathBuf>,
) -> Result<String, String> {
    if is_rp2040 {
        return flash_rp2040_blocking(
            manifest,
            port,
            board_override,
            live_board,
            vid_pid,
            firmware_dir,
            was_live_rp2040,
            pre_existing_uf2,
        )
        .map_err(|e| format!("{e:#}"));
    }
    flash_slip_blocking(
        manifest,
        port,
        board_override,
        live_board,
        vid_pid,
        firmware_dir,
    )
    .map_err(|e| format!("{e:#}"))
}

fn flash_slip_blocking(
    manifest: &BoardManifest,
    port: &str,
    board_override: Option<&str>,
    live_board: Option<&str>,
    vid_pid: Option<(u16, u16)>,
    firmware_dir: Option<&Path>,
) -> Result<String> {
    if let Some(id) = board_override {
        let spec = manifest
            .by_id(id)
            .with_context(|| format!("unknown board '{id}'"))?;
        if spec.flash_method != "esp-slip" {
            bail!(
                "board '{}' uses '{}', not esp-slip",
                spec.id,
                spec.flash_method
            );
        }
        let image = load_firmware_bytes(spec, firmware_dir)?;
        let digest = sha256_hex(&image);
        let outcome = flash::flash_board(port, spec, &image, &mut |_| {})?;
        return match outcome {
            FlashOutcome::EspSlip(fp) => Ok(format!(
                "flashed '{}' ({}) onto {port} ({}, {:#010x}, {} bytes, sha256 {})",
                spec.id,
                spec.firmware_version,
                fp.family,
                fp.chip_magic,
                image.len(),
                &digest[..12]
            )),
            FlashOutcome::Rp2040Uf2(_) => unreachable!("esp-slip spec produced uf2 outcome"),
        };
    }

    let (spec, fp, image) = esp_slip::flash_port_resolved(
        port,
        |fp| {
            let spec = match resolve_unambiguous_slip_board(manifest, fp, vid_pid) {
                Ok(spec) => spec,
                Err(err) => {
                    if let Some(lb) = live_board
                        && let Some(spec) = manifest.by_id(lb)
                        && spec.flash_method == "esp-slip"
                        && verify_fingerprint(spec, fp).is_ok()
                    {
                        spec
                    } else {
                        return Err(err);
                    }
                }
            };
            let image = load_firmware_bytes(spec, firmware_dir)?;
            Ok((spec, image))
        },
        &mut |_| {},
    )?;
    let digest = sha256_hex(&image);
    Ok(format!(
        "flashed '{}' ({}) onto {port} ({}, {:#010x}, {} bytes, sha256 {})",
        spec.id,
        spec.firmware_version,
        fp.family,
        fp.chip_magic,
        image.len(),
        &digest[..12]
    ))
}

#[allow(clippy::too_many_arguments)]
fn flash_rp2040_blocking(
    manifest: &BoardManifest,
    port: &str,
    board_override: Option<&str>,
    live_board: Option<&str>,
    vid_pid: Option<(u16, u16)>,
    firmware_dir: Option<&Path>,
    was_live_rp2040: bool,
    pre_existing_uf2: &HashSet<PathBuf>,
) -> Result<String> {
    let spec = resolve_rp2040_spec(manifest, board_override, live_board, vid_pid)?;
    let expected_board_id = spec
        .uf2_board_id
        .as_deref()
        .unwrap_or(rp2040_uf2::DEFAULT_UF2_BOARD_ID);
    let image = load_firmware_bytes(spec, firmware_dir)?;
    rp2040_uf2::validate_uf2_image(&image)?;
    let digest = sha256_hex(&image);

    if !was_live_rp2040 {
        let _ = rp2040_uf2::trigger_bootloader_serial(port);
    }
    let vol = rp2040_uf2::wait_for_new_uf2_volume(
        expected_board_id,
        pre_existing_uf2,
        Duration::from_secs(20),
    )?;
    match flash::flash_board(&vol.root, spec, &image, &mut |_| {})? {
        FlashOutcome::Rp2040Uf2(info) => Ok(format!(
            "flashed '{}' ({}) onto {} (UF2 {}, {} bytes, sha256 {})",
            spec.id,
            spec.firmware_version,
            info.root.display(),
            info.board_id.as_deref().unwrap_or(expected_board_id),
            image.len(),
            &digest[..12]
        )),
        FlashOutcome::EspSlip(_) => unreachable!("rp2040-uf2 spec produced esp-slip outcome"),
    }
}

fn resolve_rp2040_spec<'a>(
    manifest: &'a BoardManifest,
    board_override: Option<&str>,
    live_board: Option<&str>,
    vid_pid: Option<(u16, u16)>,
) -> Result<&'a BoardSpec> {
    if let Some(id) = board_override {
        let spec = manifest
            .by_id(id)
            .with_context(|| format!("unknown board '{id}'"))?;
        if spec.flash_method != "rp2040-uf2" {
            bail!(
                "board '{}' uses '{}', not rp2040-uf2",
                spec.id,
                spec.flash_method
            );
        }
        return Ok(spec);
    }
    if let Some(lb) = live_board
        && let Some(spec) = manifest.by_id(lb)
        && spec.flash_method == "rp2040-uf2"
    {
        return Ok(spec);
    }
    if let Some((vid, pid)) = vid_pid {
        let matches: Vec<&BoardSpec> = manifest
            .matching_usb(vid, pid)
            .into_iter()
            .filter(|b| b.flash_method == "rp2040-uf2")
            .collect();
        if let [spec] = matches.as_slice() {
            return Ok(*spec);
        }
    }
    let uf2_boards: Vec<&BoardSpec> = manifest
        .boards()
        .iter()
        .filter(|b| b.flash_method == "rp2040-uf2")
        .collect();
    match uf2_boards.as_slice() {
        [spec] => Ok(*spec),
        _ => {
            bail!("unable to resolve unambiguous rp2040-uf2 board; pass board override explicitly")
        }
    }
}

fn looks_like_port_name(s: &str) -> bool {
    if s.starts_with("/dev/") && s.len() > 5 {
        return true;
    }
    if let Some(rest) = s.strip_prefix(r"\\.\") {
        return is_com_port(rest);
    }
    is_com_port(s)
}

fn is_com_port(s: &str) -> bool {
    s.len() > 3 && s[..3].eq_ignore_ascii_case("COM") && s[3..].bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn attach_identify_and_detach_lifecycle() {
        let manifest = BoardManifest::embedded();
        let expected_ver = manifest
            .by_id("esp8266-oled")
            .unwrap()
            .firmware_version
            .clone();
        let mgr = DeviceManager::new(manifest);
        let mut rx = mgr.attach_serial(
            "esp8266-a1".into(),
            "esp8266-oled".into(),
            "0.0.9".into(),
            "COM12".into(),
            Capabilities::default(),
        );
        let inv = mgr.inventory();
        assert_eq!(inv.devices.len(), 1);
        assert_eq!(
            inv.devices[0].update_available.as_deref(),
            Some(expected_ver.as_str())
        );

        mgr.identify("esp8266-a1").await.unwrap();
        assert_eq!(rx.recv().await, Some(DeviceFrame::Id));

        mgr.detach("esp8266-a1");
        assert!(mgr.inventory().devices.is_empty());
    }

    #[test]
    fn port_lease_is_exclusive_cancels_worker_and_releases_on_drop() {
        let mgr = DeviceManager::new(BoardManifest::embedded());
        let (worker_guard, cancel_rx) = mgr.try_start_serial_worker("COM12").unwrap();
        assert!(!*cancel_rx.borrow());

        // Borrowing cancels active worker and prevents concurrent lease or new worker.
        let lease = mgr.borrow_port("COM12").unwrap();
        assert_eq!(lease.port(), "COM12");
        assert!(*cancel_rx.borrow());
        assert!(mgr.is_port_leased("COM12"));
        assert!(mgr.borrow_port("COM12").is_err());

        // Other ports remain independent.
        let other_lease = mgr.borrow_port("COM13").unwrap();
        drop(other_lease);

        // Even after old worker drops, lease still blocks new workers until lease drops.
        drop(worker_guard);
        assert!(mgr.try_start_serial_worker("COM12").is_none());

        drop(lease);
        assert!(!mgr.is_port_leased("COM12"));
        assert!(mgr.try_start_serial_worker("COM12").is_some());
        assert!(mgr.borrow_port("COM12").is_ok());
    }

    #[test]
    fn resolves_port_for_live_chip_or_port_name() {
        let mgr = DeviceManager::new(BoardManifest::embedded());
        let _rx_serial = mgr.attach_serial(
            "esp8266-a1b2c3".into(),
            "esp8266-oled".into(),
            "0.1.0".into(),
            "COM12".into(),
            Capabilities::default(),
        );
        mgr.attach_virtual(DeviceSummary {
            id: "pulse-local".into(),
            board: "pulse".into(),
            fw_version: "0.1.0".into(),
            kind: DeviceKind::Pulse,
            endpoint: "pulse".into(),
            capabilities: Capabilities::default(),
            update_available: None,
        });
        assert_eq!(mgr.active_handles().len(), 1);
        assert_eq!(mgr.inventory().devices.len(), 2);

        assert_eq!(
            mgr.resolve_port_for_target("esp8266-a1b2c3").as_deref(),
            Some("COM12")
        );
        assert_eq!(mgr.resolve_port_for_target("pulse-local"), None);
        assert_eq!(mgr.resolve_port_for_target("COM7").as_deref(), Some("COM7"));
        assert_eq!(
            mgr.resolve_port_for_target("/dev/ttyUSB0").as_deref(),
            Some("/dev/ttyUSB0")
        );
        assert_eq!(mgr.resolve_port_for_target("esp32-missing"), None);
        assert_eq!(mgr.resolve_port_for_target("   "), None);
    }

    #[test]
    fn semver_update_gate_and_claim_once_per_version() {
        let manifest = BoardManifest::embedded();
        let cur_ver = manifest
            .by_id("esp8266-oled")
            .unwrap()
            .firmware_version
            .clone();
        let mgr = DeviceManager::new(manifest);

        // Newer dev firmware must never report update_available.
        let _rx_dev = mgr.attach_serial(
            "esp8266-dev".into(),
            "esp8266-oled".into(),
            "9.0.0-dev".into(),
            "COM10".into(),
            Capabilities::default(),
        );
        assert_eq!(mgr.update_available_for("esp8266-dev"), None);

        // Same version must not report update_available.
        let _rx_cur = mgr.attach_serial(
            "esp8266-cur".into(),
            "esp8266-oled".into(),
            cur_ver.clone(),
            "COM11".into(),
            Capabilities::default(),
        );
        assert_eq!(mgr.update_available_for("esp8266-cur"), None);

        // Older firmware reports update_available and can be claimed at most once.
        let _rx_old = mgr.attach_serial(
            "esp8266-old".into(),
            "esp8266-oled".into(),
            "0.0.9".into(),
            "COM12".into(),
            Capabilities::default(),
        );
        assert_eq!(
            mgr.update_available_for("esp8266-old").as_deref(),
            Some(cur_ver.as_str())
        );
        assert!(mgr.try_claim_auto_update("esp8266-old", &cur_ver));
        assert!(!mgr.try_claim_auto_update("esp8266-old", &cur_ver));
        assert!(mgr.try_claim_auto_update("esp8266-old", "9.9.9"));
    }

    #[test]
    fn updating_port_status_serializes_lowercase_and_resets_on_lease_drop() {
        let json = serde_json::to_string(&PortStatus::Updating).unwrap();
        assert_eq!(json, "\"updating\"");

        let mgr = DeviceManager::new(BoardManifest::embedded());
        mgr.update_ports(vec![PortSummary {
            port: "COM12".into(),
            vid_pid: Some("1a86:7523".into()),
            status: PortStatus::Live,
            matching_boards: vec!["esp8266-oled".into()],
            detail: Some("esp8266-old (esp8266-oled)".into()),
        }]);

        let lease = mgr.borrow_port("COM12").unwrap();
        mgr.mark_port_updating("COM12");
        assert!(mgr.is_port_updating("COM12"));
        assert_eq!(mgr.inventory().ports[0].status, PortStatus::Updating);

        drop(lease);
        assert!(!mgr.is_port_updating("COM12"));
        assert_eq!(mgr.inventory().ports[0].status, PortStatus::Candidate);
    }

    #[tokio::test]
    async fn flash_target_rejects_unknown_board_and_missing_target() {
        let mgr = DeviceManager::new(BoardManifest::embedded());
        let err = mgr
            .flash_target("COM99", Some("nonexistent-board"), None)
            .await
            .unwrap_err();
        assert!(err.contains("unknown board"));

        let err = mgr
            .flash_target("missing-chip-id", None, None)
            .await
            .unwrap_err();
        assert!(err.contains("did not resolve to a serial port"));
    }
}
