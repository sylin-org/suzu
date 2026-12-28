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
mod update;
pub mod validate;
pub use update::{
    Approval, BootObservation, FlashPlan, TransferEvidence, UpdateState, UpdateStatus,
};

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, broadcast, mpsc, watch};

use self::flash::ChipFingerprint;
use self::flash::{esp_slip, load_firmware_bytes, rp2040_uf2, sha256_hex, verify_fingerprint};
use self::manifest::{BoardManifest, BoardSpec, Capabilities};
use self::protocol::DeviceFrame;
/// Match manifest boards against detected silicon chip magic (narrowed by USB VID:PID if available).
pub(super) fn matching_boards_for_fingerprint<'a>(
    manifest: &'a BoardManifest,
    fp: &ChipFingerprint,
    vid_pid: Option<(u16, u16)>,
) -> Vec<&'a BoardSpec> {
    let magic_matches = manifest.by_chip_magic(fp.chip_magic);
    if let Some((vid, pid)) = vid_pid {
        let narrowed: Vec<&BoardSpec> = magic_matches
            .iter()
            .copied()
            .filter(|b| b.matches_vid_pid(vid, pid))
            .collect();
        if !narrowed.is_empty() {
            return narrowed;
        }
    }
    magic_matches
}

/// Resolve a single unambiguous ESP SLIP board from silicon fingerprint, or abort cleanly.
pub(super) fn resolve_unambiguous_slip_board<'a>(
    manifest: &'a BoardManifest,
    fp: &ChipFingerprint,
    vid_pid: Option<(u16, u16)>,
) -> Result<&'a BoardSpec> {
    let matches = matching_boards_for_fingerprint(manifest, fp, vid_pid);
    match matches.as_slice() {
        [] => bail!(
            "silicon {} ({:#010x}) does not match any supported board in manifest",
            fp.family,
            fp.chip_magic
        ),
        [spec] => {
            anyhow::ensure!(spec.flash_method == "esp-slip", "unsupported ROM method");
            Ok(*spec)
        }
        many => {
            let ids: Vec<&str> = many.iter().map(|b| b.id.as_str()).collect();
            bail!(
                "silicon {} ({:#010x}) matches multiple boards ({})",
                fp.family,
                fp.chip_magic,
                ids.join(", ")
            )
        }
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortSummary {
    pub port: String,
    pub vid_pid: Option<String>,
    pub status: PortStatus,
    pub matching_boards: Vec<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInventory {
    /// Opaque per-attachment tokens, indexed by serial endpoint.
    #[serde(default)]
    pub targets: BTreeMap<String, String>,
    pub devices: Vec<DeviceSummary>,
    #[serde(default)]
    pub updates: Vec<UpdateStatus>,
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
    pub generation: u64,
    pub chip_id: String,
    pub key: String,
    pub value: String,
}

struct RegisteredDevice {
    generation: u64,
    summary: DeviceSummary,
    handle: ActiveDevice,
}

struct BootRequest {
    claimed: Arc<std::sync::atomic::AtomicBool>,
    deadline: std::time::Instant,
    ack: std::sync::mpsc::SyncSender<std::io::Result<()>>,
}

impl BootRequest {
    // The updater may revoke a queued request. A running write owns it
    // exclusively until the bridge sends its result.
    fn start(&self) -> bool {
        std::time::Instant::now() < self.deadline
            && !self.claimed.swap(true, std::sync::atomic::Ordering::AcqRel)
    }
}

struct SerialWorkerEntry {
    id: u64,
    boot: Option<std::sync::mpsc::SyncSender<BootRequest>>,
    cancel_tx: watch::Sender<bool>,
}

#[derive(Default)]
struct DiscoveryHealth {
    scanned: Option<std::time::Instant>,
    scan_error: Option<String>,
    worker_error: Option<(std::time::Instant, String)>,
}

struct Inner {
    discovery: DiscoveryHealth,
    devices: BTreeMap<String, RegisteredDevice>,
    virtual_devices: BTreeMap<String, DeviceSummary>,
    ports: BTreeMap<String, PortSummary>,
    leased_ports: BTreeSet<String>,
    updating_ports: BTreeSet<String>,
    updates: std::collections::VecDeque<UpdateStatus>,
    sessions: BTreeMap<u64, (String, String)>,
    port_generations: BTreeMap<String, u64>,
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
            if guard.port_generations.remove(&self.port).is_some() {
                drop(guard);
                let _ = self.manager.inventory_tx.send(());
            }
        }
    }
}

/// Owns the embedded board manifest, port inventory, and active device handles.
#[derive(Clone)]
pub struct DeviceManager {
    manifest: Arc<BoardManifest>,
    inner: Arc<Mutex<Inner>>,
    shutting_down: Arc<std::sync::atomic::AtomicBool>,
    flash_lock: Arc<Semaphore>,
    attached_tx: broadcast::Sender<ActiveDevice>,
    device_cfg_tx: broadcast::Sender<DeviceConfigEvent>,
    inventory_tx: broadcast::Sender<()>,
    pending: Arc<Mutex<std::collections::VecDeque<DeviceConfigEvent>>>,
    config_ready: Arc<tokio::sync::Notify>,
}

impl DeviceManager {
    pub fn new(manifest: BoardManifest) -> Self {
        let (inventory_tx, _) = broadcast::channel(64);
        Self {
            manifest: Arc::new(manifest),
            inner: Arc::new(Mutex::new(Inner {
                discovery: Default::default(),
                devices: BTreeMap::new(),
                virtual_devices: BTreeMap::new(),
                ports: BTreeMap::new(),
                leased_ports: BTreeSet::new(),
                updating_ports: BTreeSet::new(),
                updates: Default::default(),
                sessions: Default::default(),
                port_generations: Default::default(),
                attempted_updates: HashSet::new(),
                serial_workers: BTreeMap::new(),
                // Avoid recycling approval tokens on daemon restart.
                next_worker_id: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as u64,
            })),
            shutting_down: Default::default(),
            flash_lock: Arc::new(Semaphore::new(1)),
            attached_tx: broadcast::channel(64).0,
            device_cfg_tx: broadcast::channel(64).0,
            inventory_tx,
            pending: Default::default(),
            config_ready: Default::default(),
        }
    }

    pub fn manifest(&self) -> &BoardManifest {
        &self.manifest
    }

    /// Compatibility stream for external listeners. Use inventory for current state.
    pub fn subscribe_attached(&self) -> broadcast::Receiver<ActiveDevice> {
        self.attached_tx.subscribe()
    }

    /// Observe button changes without consuming the daemon's persistence queue.
    pub fn subscribe_device_config(&self) -> broadcast::Receiver<DeviceConfigEvent> {
        self.device_cfg_tx.subscribe()
    }

    /// Subscribe to inventory changes (live device attach/detach or port scan updates).
    pub fn subscribe_inventory(&self) -> broadcast::Receiver<()> {
        self.inventory_tx.subscribe()
    }

    // A single consumer drains the latest change per session and key. Notify
    // retains a permit even when discovery starts before the saver is polled.
    pub async fn next_device_config(&self) -> DeviceConfigEvent {
        loop {
            if let Some(ev) = self.pop_device_config() {
                return ev;
            }
            self.config_ready.notified().await;
        }
    }
    pub fn pop_device_config(&self) -> Option<DeviceConfigEvent> {
        self.pending
            .lock()
            .expect("pending preferences")
            .pop_front()
    }
    fn report_device_config(&self, generation: u64, chip_id: String, key: String, value: String) {
        let mut queue = self.pending.lock().expect("pending preferences");
        queue.retain(|ev| ev.generation != generation || ev.chip_id != chip_id || ev.key != key);
        if queue.len() >= 512
            && let Some(old) = queue.pop_front()
        {
            eprintln!(
                "suzu: preference queue full, lost {} for {}",
                old.key, old.chip_id
            );
        }
        let event = DeviceConfigEvent {
            generation,
            chip_id,
            key,
            value,
        };
        let _ = self.device_cfg_tx.send(event.clone());
        queue.push_back(event);
        drop(queue);
        self.config_ready.notify_one();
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
        self.register(id, board, fw_version, endpoint, capabilities)
            .1
    }

    fn register(
        &self,
        id: String,
        board: String,
        fw_version: String,
        endpoint: String,
        capabilities: Capabilities,
    ) -> (u64, mpsc::Receiver<DeviceFrame>) {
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

        let generation;
        {
            let mut guard = self.inner.lock().expect("device lock poisoned");
            generation = guard.next_worker_id;
            guard.next_worker_id += 1;
            if guard.leased_ports.contains(&summary.endpoint) {
                return (generation, rx);
            }
            guard
                .sessions
                .insert(generation, (id.clone(), summary.endpoint.clone()));
            guard
                .port_generations
                .insert(summary.endpoint.clone(), generation);
            guard.observe_greeting(&summary);
            if let Some(port) = guard.ports.get_mut(&summary.endpoint) {
                port.status = PortStatus::Live;
                port.detail = Some(format!("{} ({})", summary.id, summary.board));
            }
            guard.devices.insert(
                id,
                RegisteredDevice {
                    generation,
                    summary,
                    handle: handle.clone(),
                },
            );
            let _ = self.attached_tx.send(handle);
        }
        let _ = self.inventory_tx.send(());
        (generation, rx)
    }

    pub fn is_current(&self, id: &str, generation: u64) -> bool {
        self.inner
            .lock()
            .unwrap()
            .devices
            .get(id)
            .is_some_and(|d| d.generation == generation)
    }

    pub fn detach(&self, id: &str) {
        let generation = self
            .inner
            .lock()
            .unwrap()
            .devices
            .get(id)
            .map(|d| d.generation);
        if let Some(generation) = generation {
            self.detach_session(id, generation);
        }
    }

    fn detach_session(&self, id: &str, generation: u64) {
        let removed = {
            let mut guard = self.inner.lock().expect("device lock poisoned");
            if let Some((_, port)) = guard.sessions.remove(&generation)
                && guard.port_generations.get(&port) == Some(&generation)
            {
                guard.port_generations.remove(&port);
            }
            if !guard
                .devices
                .get(id)
                .is_some_and(|d| d.generation == generation)
            {
                return;
            }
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

    pub fn serial_health(&self) -> (Option<u64>, Option<String>) {
        let inner = self.inner.lock().expect("device lock poisoned");
        let health = &inner.discovery;
        (
            health.scanned.map(|at| at.elapsed().as_millis() as u64),
            health.scan_error.clone().or_else(|| {
                health
                    .worker_error
                    .as_ref()
                    .filter(|(at, _)| at.elapsed().as_secs() < 30)
                    .map(|(_, e)| e.clone())
            }),
        )
    }

    pub fn update_ports(&self, ports: Vec<PortSummary>) {
        let mut guard = self.inner.lock().expect("device lock poisoned");
        let mut next: BTreeMap<_, _> = ports.into_iter().map(|p| (p.port.clone(), p)).collect();
        for (name, port) in &mut next {
            if guard.updating_ports.contains(name) {
                port.status = PortStatus::Updating;
                port.detail = Some("updating firmware...".into());
            } else if let Some(d) = guard.devices.values().find(|d| d.summary.endpoint == *name)
                && !guard.leased_ports.contains(name)
            {
                port.status = PortStatus::Live;
                port.detail = Some(format!("{} ({})", d.summary.id, d.summary.board));
            }
        }
        for port in &guard.updating_ports {
            if let Some(old) = guard.ports.get(port) {
                next.entry(port.clone()).or_insert_with(|| old.clone());
            }
        }
        let mut tokens = BTreeMap::new();
        for (port, summary) in &next {
            let old = guard.ports.get(port);
            let previous = guard.port_generations.get(port).copied();
            let unchanged = old.is_some_and(|p| {
                p.status == summary.status
                    && p.vid_pid == summary.vid_pid
                    && p.matching_boards == summary.matching_boards
            });
            let token = if let Some(prev) = previous.filter(|_| {
                unchanged
                    || guard.leased_ports.contains(port)
                    || (old.is_none() && summary.status == PortStatus::Live)
            }) {
                prev
            } else {
                let next = guard.next_worker_id;
                guard.next_worker_id += 1;
                next
            };
            tokens.insert(port.clone(), token);
        }
        if guard.ports == next && guard.port_generations == tokens {
            return;
        }
        guard.port_generations = tokens;
        guard.ports = next;
        drop(guard);
        let _ = self.inventory_tx.send(());
    }

    pub fn inventory(&self) -> DeviceInventory {
        let guard = self.inner.lock().expect("device lock poisoned");
        DeviceInventory {
            targets: guard
                .port_generations
                .iter()
                .map(|(p, g)| (p.clone(), g.to_string()))
                .collect(),
            devices: guard
                .devices
                .values()
                .map(|d| d.summary.clone())
                .chain(guard.virtual_devices.values().cloned())
                .collect(),
            updates: guard.updates.iter().cloned().collect(),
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
        self.reserve_port(port, None)
    }

    fn reserve_port(
        &self,
        port: &str,
        intent: Option<&update::Intent>,
    ) -> Result<PortLease, &'static str> {
        let port = port.trim();
        if port.is_empty() {
            return Err("port name cannot be empty");
        }
        {
            let mut guard = self.inner.lock().expect("device lock poisoned");
            if guard.leased_ports.contains(port) {
                return Err("port is already leased");
            }
            if let Some(expected) = intent {
                expected.recheck(&guard)?;
            }
            guard.leased_ports.insert(port.to_string());
            if intent.is_none()
                && let Some(worker) = guard.serial_workers.get(port)
            {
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
            if removed && guard.ports.contains_key(port) {
                let generation = guard.next_worker_id;
                guard.next_worker_id += 1;
                guard.port_generations.insert(port.to_owned(), generation);
            }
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
        guard.attempted_updates.len() < 4096
            && guard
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

    /// Resolve a target identifier (`chip-id` of a live serial device, known port,
    /// or port-shaped name such as `COM12` / `/dev/ttyUSB0`) to a serial port name.
    pub fn resolve_port_for_target(&self, target: &str) -> Option<String> {
        let target = target.trim();
        if target.is_empty() {
            return None;
        }
        let guard = self.inner.lock().expect("device lock poisoned");
        if let Some(dev) = guard.devices.get(target) {
            if guard.ports.contains_key(target) && target != dev.summary.endpoint {
                return None;
            }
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
        guard.serial_workers.insert(
            port.to_string(),
            SerialWorkerEntry {
                id,
                cancel_tx,
                boot: None,
            },
        );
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
    #[tokio::test]
    async fn subscribers_do_not_consume_saves_and_overflow_keeps_recent_changes() {
        let m = DeviceManager::new(BoardManifest::embedded());
        let mut attachments = m.subscribe_attached();
        let mut observer = m.subscribe_device_config();
        let caps = m
            .manifest()
            .by_id("esp8266-oled")
            .unwrap()
            .default_capabilities();
        let (first, _) = m.register(
            "test".into(),
            "esp8266-oled".into(),
            "1".into(),
            "fake".into(),
            caps.clone(),
        );
        assert_eq!(attachments.try_recv().unwrap().id, "test");
        m.report_device_config(first, "test".into(), "brightness".into(), "23".into());
        assert_eq!(observer.try_recv().unwrap(), m.next_device_config().await);
        for i in 0..512 {
            m.report_device_config(first, "test".into(), i.to_string(), "1".into());
        }
        let (second, _) = m.register(
            "test".into(),
            "esp8266-oled".into(),
            "1".into(),
            "fake".into(),
            caps,
        );
        m.report_device_config(second, "test".into(), "brightness".into(), "99".into());
        assert_eq!(m.pop_device_config().unwrap().key, "1");
        for _ in 0..510 {
            let ev = m.pop_device_config().unwrap();
            assert!(!m.is_current(&ev.chip_id, ev.generation));
        }
        let last = m.pop_device_config().unwrap();
        assert_eq!(last.value, "99");
        assert!(m.is_current(&last.chip_id, last.generation));
        assert!(m.pop_device_config().is_none());
    }

    #[tokio::test]
    async fn slow_saver_keeps_latest_per_key() {
        let m = DeviceManager::new(BoardManifest::embedded());
        for n in 0..1024 {
            m.report_device_config(1, "a".into(), format!("key{}", n % 2), n.to_string());
        }
        assert_eq!(m.next_device_config().await.value, "1022");
        assert_eq!(m.next_device_config().await.value, "1023");
        assert!(m.pop_device_config().is_none());
    }
}
