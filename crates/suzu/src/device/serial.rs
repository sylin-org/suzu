//! Event-driven USB serial discovery, hi-first session loop, and blocking-I/O bridge.

#[cfg(any(target_os = "freebsd", test))]
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;

use serialport::{SerialPort, SerialPortInfo, SerialPortType};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use super::protocol::{self, DeviceFrame};
use super::{DeviceManager, PortStatus, PortSummary, SerialWorkerGuard};

const DISCOVERY_INTERVAL: Duration = Duration::from_secs(2);
const SERIAL_BAUD: u32 = 115_200;
const SERIAL_READ_TIMEOUT: Duration = Duration::from_millis(100);
const SERIAL_TX_POLL: Duration = Duration::from_millis(10);
const IDLE_READ_INTERVAL_TICKS: u8 = 20;
const MAX_LINE_BYTES: usize = 4096;

struct DetachGuard {
    devices: DeviceManager,
    generation: u64,
    chip_id: String,
}

impl Drop for DetachGuard {
    fn drop(&mut self) {
        self.devices.detach_session(&self.chip_id, self.generation);
    }
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run a transport-agnostic Suzu wire session over any async `reader`/`writer` pair.
///
/// Enforces the **hi-first invariant**: zero bytes are written to `writer` until a valid
/// `hi <chip-id> <board> <fw-ver> [...]` line is received. Detaches cleanly via an RAII
/// drop guard on EOF, read/write error, `cancel`, or if the device re-sends `hi` while live.
pub async fn run_stream<R, W>(
    reader: R,
    writer: W,
    endpoint: String,
    devices: DeviceManager,
    cancel: watch::Receiver<bool>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    run_stream_with_auto_update(reader, writer, endpoint, devices, cancel, false, None).await;
}

pub(crate) async fn run_stream_with_auto_update<R, W>(
    reader: R,
    mut writer: W,
    endpoint: String,
    devices: DeviceManager,
    mut cancel: watch::Receiver<bool>,
    auto_update: bool,
    firmware_dir: Option<PathBuf>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    if *cancel.borrow() {
        return;
    }

    let mut buf_reader = BufReader::new(reader);
    let mut buf = Vec::with_capacity(256);

    // Phase 1: Wait for a valid `hi` handshake before writing a single byte.
    let hi = loop {
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    return;
                }
            }
            res = read_serial_line(&mut buf_reader, &mut buf) => {
                match res {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {
                        if buf.len() > MAX_LINE_BYTES || !buf.ends_with(b"\n") {
                            buf.clear();
                            continue;
                        }
                        let parsed = std::str::from_utf8(&buf).ok().and_then(protocol::parse_hi);
                        buf.clear();
                        if let Some(hi) = parsed {
                            break hi;
                        }
                    }
                }
            }
        }
    };

    // Phase 2: Resolve capabilities, attach to `DeviceManager`, and forward frames.
    let caps = devices.manifest().resolve_peer(&hi);
    let chip_id = hi.chip_id.clone();
    let board = hi.board.clone();
    let fw_version = hi.fw_version.clone();
    let (generation, mut rx) = devices.register(
        chip_id.clone(),
        hi.board,
        hi.fw_version,
        endpoint.clone(),
        caps.clone(),
    );
    let _detach_guard = DetachGuard {
        devices: devices.clone(),
        generation,
        chip_id: chip_id.clone(),
    };

    if auto_update
        && devices
            .manifest()
            .by_id(&board)
            .is_some_and(|s| s.automatic_eligible(&fw_version))
        && let Some(target_ver) = devices.update_available_for(&chip_id)
        && devices.try_claim_auto_update(&chip_id, &target_ver)
    {
        let upd_devices = devices.clone();
        let upd_chip = chip_id.clone();
        let upd_board = board;
        let upd_fw = fw_version;
        let upd_endpoint = endpoint;
        let upd_dir = firmware_dir;
        tokio::spawn(async move {
            eprintln!(
                "suzu: auto-updating {upd_chip} ({upd_board}) {upd_fw} -> {target_ver} on {upd_endpoint}..."
            );
            match upd_devices
                .flash_checked(
                    &upd_chip,
                    Some(&upd_board),
                    upd_dir.as_deref(),
                    Some((generation, &upd_endpoint)),
                    None,
                )
                .await
            {
                Ok(msg) => {
                    eprintln!("suzu: auto-update result for {upd_chip} on {upd_endpoint}: {msg}");
                }
                Err(err) => {
                    eprintln!("suzu: auto-update failed for {upd_chip} on {upd_endpoint}: {err}");
                }
            }
        });
    }

    loop {
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(100),
                        write_frame(&mut writer, &DeviceFrame::Bye, caps.max_line),
                    )
                    .await;
                    break;
                }
            }
            frame = rx.recv() => {
                let Some(frame) = frame else {
                    let _ = tokio::time::timeout(Duration::from_millis(100),write_frame(&mut writer,&DeviceFrame::Bye,caps.max_line)).await;
                    break;
                };
                if !matches!(tokio::time::timeout(Duration::from_secs(1),write_frame(&mut writer, &frame, caps.max_line)).await, Ok(Ok(_))) {
                    break;
                }
            }
            res = read_serial_line(&mut buf_reader, &mut buf) => {
                match res {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if buf.len() > MAX_LINE_BYTES || !buf.ends_with(b"\n") {
                            buf.clear();
                            continue;
                        }
                        let line = std::str::from_utf8(&buf).ok();
                        let re_hi = line.and_then(protocol::parse_hi).is_some();
                        let dev_cfg = line.and_then(protocol::parse_device_cfg);
                        buf.clear();
                        if re_hi {
                            let _ = tokio::time::timeout(Duration::from_millis(100),write_frame(&mut writer,&DeviceFrame::Bye,caps.max_line)).await;
                            break;
                        }
                        if let Some(cfg) = dev_cfg {
                            devices.report_device_config(generation,chip_id.clone(), cfg.key, cfg.value);
                        }
                    }
                }
            }
        }
    }
}

// Persist partial reads across select! cancellation. Keep one overflow byte
// so the caller discards the entire noisy line, including any apparent hi.
async fn read_serial_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    buf: &mut Vec<u8>,
) -> io::Result<usize> {
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(0);
        }
        let end = chunk.iter().position(|&b| b == b'\n');
        let used = end.map_or(chunk.len(), |n| n + 1);
        let keep = used.min((MAX_LINE_BYTES + 1).saturating_sub(buf.len()));
        buf.extend_from_slice(&chunk[..keep]);
        reader.consume(used);
        if end.is_some() {
            return Ok(buf.len());
        }
    }
}

async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &DeviceFrame,
    max_line: usize,
) -> io::Result<()> {
    for line in protocol::encode_frame(frame, max_line) {
        writer.write_all(line.as_bytes()).await?;
    }
    writer.flush().await
}

fn worker_error(devices: &DeviceManager, message: String) {
    eprintln!("suzu: serial worker: {message}");
    devices
        .inner
        .lock()
        .expect("device lock poisoned")
        .discovery
        .worker_error = Some((std::time::Instant::now(), message));
}

fn observe_join(devices: &DeviceManager, result: Result<io::Result<()>, tokio::task::JoinError>) {
    match result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => worker_error(devices, e.to_string()),
        Err(e) => worker_error(devices, format!("task failed: {e}")),
    }
}

fn publish_scan(devices: &DeviceManager, result: Result<Vec<PortSummary>, String>) {
    let ports = match result {
        Ok(ports) => {
            let mut inner = devices.inner.lock().expect("device lock poisoned");
            inner.discovery.scanned = Some(std::time::Instant::now());
            inner.discovery.scan_error = None;
            ports
        }
        Err(e) => {
            let mut inner = devices.inner.lock().expect("device lock poisoned");
            if inner.discovery.scan_error.as_ref() != Some(&e) {
                eprintln!("suzu: serial discovery: {e}");
            }
            inner.discovery.scan_error = Some(e);
            Vec::new()
        }
    };
    devices.update_ports(ports);
}

/// Poll USB serial ports every 2 s, filter by manifest VID:PID, respect `ignored_ports`
/// and `PortLease`s, and run `run_stream` workers for candidate ports.
pub async fn run_discovery(
    devices: DeviceManager,
    ignored_ports: Vec<String>,
    auto_update: bool,
    firmware_dir: Option<PathBuf>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(DISCOVERY_INTERVAL);
    let mut workers = JoinSet::new();

    loop {
        while let Some(result) = workers.try_join_next() {
            observe_join(&devices, result);
        }

        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            _ = interval.tick() => {
                discover_once(
                    &devices,
                    &ignored_ports,
                    auto_update,
                    &firmware_dir,
                    &shutdown,
                    &mut workers,
                )
                .await;
            }
        }
    }

    while let Some(result) = workers.join_next().await {
        observe_join(&devices, result);
    }
}

/// Enumerate serial ports across platforms, enriching FreeBSD `/dev/cuaU*`
/// devices with USB VID:PID metadata from `sysctl` (since `serialport` reports
/// `SerialPortType::Unknown` on FreeBSD).
pub(crate) fn available_serial_ports() -> serialport::Result<Vec<SerialPortInfo>> {
    #[allow(unused_mut)]
    let mut ports = serialport::available_ports()?;
    #[cfg(target_os = "freebsd")]
    enrich_freebsd_usb_ports(&mut ports);
    Ok(ports)
}

#[cfg(any(target_os = "freebsd", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct FreeBsdUsbMeta {
    vid: u16,
    pid: u16,
    sernum: Option<String>,
    product: Option<String>,
}

/// Parse FreeBSD `sysctl dev` output to map `/dev/cua<ttyname>` paths to USB VID:PID metadata.
#[cfg(any(target_os = "freebsd", test))]
fn parse_freebsd_sysctl_usb_ports(sysctl_output: &str) -> HashMap<String, FreeBsdUsbMeta> {
    let mut descs: HashMap<String, String> = HashMap::new();
    let mut pnp_entries: Vec<(String, String)> = Vec::new();

    for line in sysctl_output.lines() {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        if let Some(prefix) = key.strip_suffix(".%desc") {
            descs.insert(prefix.to_string(), val.to_string());
        } else if let Some(prefix) = key.strip_suffix(".%pnpinfo")
            && val.contains("ttyname=")
        {
            pnp_entries.push((prefix.to_string(), val.to_string()));
        }
    }

    let mut out = HashMap::new();
    for (prefix, pnp) in pnp_entries {
        let mut vid: Option<u16> = None;
        let mut pid: Option<u16> = None;
        let mut ttyname: Option<String> = None;
        let mut ttyports: usize = 1;
        let mut sernum: Option<String> = None;

        for tok in pnp.split_whitespace() {
            if let Some(v) = tok.strip_prefix("vendor=") {
                vid = parse_hex_u16(v);
            } else if let Some(v) = tok.strip_prefix("product=") {
                pid = parse_hex_u16(v);
            } else if let Some(v) = tok.strip_prefix("ttyname=") {
                let clean = v.trim_matches('"');
                if !clean.is_empty() {
                    ttyname = Some(clean.to_string());
                }
            } else if let Some(v) = tok.strip_prefix("ttyports=") {
                if let Ok(n) = v.parse::<usize>() {
                    ttyports = n.max(1);
                }
            } else if let Some(v) = tok.strip_prefix("sernum=") {
                let clean = v.trim_matches('"');
                if !clean.is_empty() {
                    sernum = Some(clean.to_string());
                }
            }
        }

        let (Some(vid), Some(pid), Some(ttyname)) = (vid, pid, ttyname) else {
            continue;
        };
        let meta = FreeBsdUsbMeta {
            vid,
            pid,
            sernum,
            product: descs.get(&prefix).cloned(),
        };
        if ttyports == 1 {
            out.insert(format!("/dev/cua{ttyname}"), meta);
        } else {
            for idx in 0..ttyports {
                out.insert(format!("/dev/cua{ttyname}.{idx}"), meta.clone());
            }
        }
    }
    out
}

#[cfg(any(target_os = "freebsd", test))]
fn parse_hex_u16(raw: &str) -> Option<u16> {
    let hex = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or(raw.trim());
    u16::from_str_radix(hex, 16).ok()
}

#[cfg(any(target_os = "freebsd", test))]
fn apply_freebsd_usb_meta(
    ports: &mut [SerialPortInfo],
    meta_map: &HashMap<String, FreeBsdUsbMeta>,
) {
    for info in ports.iter_mut() {
        if matches!(info.port_type, SerialPortType::UsbPort(_)) {
            continue;
        }
        if let Some(meta) = meta_map.get(&info.port_name) {
            info.port_type = SerialPortType::UsbPort(serialport::UsbPortInfo {
                vid: meta.vid,
                pid: meta.pid,
                serial_number: meta.sernum.clone(),
                manufacturer: None,
                product: meta.product.clone(),
            });
        }
    }
}

#[cfg(target_os = "freebsd")]
fn enrich_freebsd_usb_ports(ports: &mut [SerialPortInfo]) {
    let Ok(out) = std::process::Command::new("sysctl").arg("dev").output() else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let meta_map = parse_freebsd_sysctl_usb_ports(&text);
    apply_freebsd_usb_meta(ports, &meta_map);
}

async fn discover_once(
    devices: &DeviceManager,
    ignored_ports: &[String],
    auto_update: bool,
    firmware_dir: &Option<PathBuf>,
    shutdown: &watch::Receiver<bool>,
    workers: &mut JoinSet<io::Result<()>>,
) {
    let available = match tokio::task::spawn_blocking(available_serial_ports).await {
        Ok(Ok(ports)) => ports,
        Ok(Err(err)) => return publish_scan(devices, Err(err.to_string())),
        Err(err) => return publish_scan(devices, Err(err.to_string())),
    };

    if *shutdown.borrow() {
        return;
    }

    let mut summaries = Vec::new();
    let mut pending = Vec::new();

    for info in available {
        let SerialPortType::UsbPort(usb) = info.port_type else {
            continue;
        };

        let matches = devices.manifest().matching_usb(usb.vid, usb.pid);
        if matches.is_empty() {
            continue;
        }

        let port_name = info.port_name;
        let vid_pid = Some(format!("{:04x}:{:04x}", usb.vid, usb.pid));
        let matching_boards: Vec<String> = matches.iter().map(|b| b.id.clone()).collect();

        if is_ignored_port(&port_name, ignored_ports) {
            summaries.push(PortSummary {
                port: port_name,
                vid_pid,
                status: PortStatus::Ignored,
                matching_boards,
                detail: Some("ignored by config".into()),
            });
            continue;
        }

        if devices.is_port_leased(&port_name) {
            let (status, detail) = if devices.is_port_updating(&port_name) {
                (PortStatus::Updating, Some("updating firmware...".into()))
            } else {
                (PortStatus::Busy, Some("leased for flashing".into()))
            };
            summaries.push(PortSummary {
                port: port_name,
                vid_pid,
                status,
                matching_boards,
                detail,
            });
            continue;
        }

        if devices.has_serial_worker(&port_name) {
            let (status, detail) =
                if let Some((chip_id, board)) = devices.live_serial_device_on_port(&port_name) {
                    (PortStatus::Live, Some(format!("{chip_id} ({board})")))
                } else {
                    (
                        PortStatus::Candidate,
                        usb.product.or_else(|| Some("awaiting hi handshake".into())),
                    )
                };
            summaries.push(PortSummary {
                port: port_name,
                vid_pid,
                status,
                matching_boards,
                detail,
            });
            continue;
        }

        let Some((worker_guard, worker_cancel)) = devices.try_start_serial_worker(&port_name)
        else {
            continue;
        };

        let open_name = port_name.clone();
        let open_res = tokio::task::spawn_blocking(move || {
            let builder = serialport::new(&open_name, SERIAL_BAUD).timeout(SERIAL_READ_TIMEOUT);
            // On Windows, keep DTR low on open so NodeMCU/ESP auto-reset circuits stay idle.
            // On Unix/Linux, the kernel raises BOTH DTR=1 and RTS=1 on open(); clearing only
            // DTR via `dtr_on_open(false)` leaves (DTR=0, RTS=1), which pulls EN low and holds
            // ESP8266/ESP32 boards in permanent hardware reset. Clear RTS first, then DTR.
            #[cfg(windows)]
            let builder = builder.dtr_on_open(false);
            let mut port = builder.open()?;
            let _ = port.write_request_to_send(false);
            let _ = port.write_data_terminal_ready(false);
            Ok::<Box<dyn SerialPort>, serialport::Error>(port)
        })
        .await;

        match open_res {
            Ok(Ok(serial_port)) => {
                summaries.push(PortSummary {
                    port: port_name.clone(),
                    vid_pid,
                    status: PortStatus::Candidate,
                    matching_boards,
                    detail: usb.product.or_else(|| Some("opened, awaiting hi".into())),
                });

                let worker_devices = devices.clone();
                let worker_shutdown = shutdown.clone();
                let worker_firmware_dir = firmware_dir.clone();
                pending.push(async move {
                    run_serial_worker(
                        serial_port,
                        port_name,
                        worker_devices,
                        worker_guard,
                        worker_cancel,
                        worker_shutdown,
                        auto_update,
                        worker_firmware_dir,
                    )
                    .await
                });
            }
            Ok(Err(err)) => {
                drop(worker_guard);
                summaries.push(PortSummary {
                    port: port_name,
                    vid_pid,
                    status: PortStatus::Busy,
                    matching_boards,
                    detail: Some(open_error_detail(&err)),
                });
            }
            Err(err) => {
                worker_error(devices, format!("opening {port_name}: {err}"));
                drop(worker_guard);
            }
        }
    }

    // A fast greeting can launch an automatic update immediately. Publish
    // the USB identities before any new worker can capture its target.
    publish_scan(devices, Ok(summaries));
    for worker in pending {
        workers.spawn(worker);
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_serial_worker(
    serial_port: Box<dyn SerialPort>,
    port_name: String,
    devices: DeviceManager,
    _worker_guard: SerialWorkerGuard,
    mut worker_cancel: watch::Receiver<bool>,
    mut shutdown: watch::Receiver<bool>,
    auto_update: bool,
    firmware_dir: Option<PathBuf>,
) -> io::Result<()> {
    let (session_cancel_tx, session_cancel_rx) = watch::channel(false);
    let _cancel_bridge = AbortOnDrop(tokio::spawn({
        let session_cancel_tx = session_cancel_tx.clone();
        async move {
            tokio::select! {
                _ = wait_cancelled(&mut worker_cancel) => {}
                _ = wait_cancelled(&mut shutdown) => {}
            }
            let _ = session_cancel_tx.send(true);
        }
    }));

    let (stream_side, bridge_side) = tokio::io::duplex(8192);
    let (stream_reader, stream_writer) = tokio::io::split(stream_side);
    let (mut bridge_read, mut bridge_write) = tokio::io::split(bridge_side);

    let (in_tx, mut in_rx) = mpsc::channel::<Vec<u8>>(32);
    let (out_tx, out_rx) = std_mpsc::sync_channel::<Vec<u8>>(16);

    let _rx_pump = AbortOnDrop(tokio::spawn(async move {
        while let Some(chunk) = in_rx.recv().await {
            if bridge_write.write_all(&chunk).await.is_err() {
                break;
            }
        }
    }));

    let mut tx_pump = tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        loop {
            match bridge_read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut chunk = buf[..n].to_vec();
                    loop {
                        match out_tx.try_send(chunk) {
                            Ok(()) => break,
                            Err(std_mpsc::TrySendError::Disconnected(_)) => return,
                            Err(std_mpsc::TrySendError::Full(bytes)) => {
                                chunk = bytes;
                                tokio::time::sleep(Duration::from_millis(5)).await;
                            }
                        }
                    }
                }
            }
        }
    });

    let (stop_bridge, blocking_cancel) = watch::channel(false);
    let (boot_tx, boot_rx) = std_mpsc::sync_channel(1);
    if let Some(worker) = devices
        .inner
        .lock()
        .unwrap()
        .serial_workers
        .get_mut(&port_name)
    {
        worker.boot = Some(boot_tx);
    }
    let io_task = tokio::task::spawn_blocking(move || {
        blocking_serial_bridge(serial_port, in_tx, out_rx, blocking_cancel, boot_rx)
    });

    run_stream_with_auto_update(
        stream_reader,
        stream_writer,
        port_name,
        devices,
        session_cancel_rx,
        auto_update,
        firmware_dir,
    )
    .await;

    // `stream_writer` has been dropped; let `tx_pump` flush any final `bye\n`
    // before signalling the blocking bridge to stop.
    let pump = match tokio::time::timeout(Duration::from_millis(150), &mut tx_pump).await {
        Ok(result) => result.map_err(io::Error::other),
        Err(_) => {
            tx_pump.abort();
            let _ = tx_pump.await;
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "serial transmit pump did not drain",
            ))
        }
    };
    let _ = stop_bridge.send(true);
    let bridge = io_task.await.map_err(io::Error::other)?;
    pump.and(bridge)
}

fn blocking_serial_bridge(
    mut port: Box<dyn SerialPort>,
    in_tx: mpsc::Sender<Vec<u8>>,
    out_rx: std_mpsc::Receiver<Vec<u8>>,
    cancel: watch::Receiver<bool>,
    boot: std_mpsc::Receiver<super::BootRequest>,
) -> io::Result<()> {
    let mut read_buf = [0u8; 1024];
    let mut idle_ticks: u8 = 0;

    loop {
        if let Ok(request) = boot.try_recv() {
            if !request.start() {
                let _ = request.ack.send(Err(io::ErrorKind::TimedOut.into()));
                continue;
            }
            // A leading newline terminates a partially drained frame.
            let result = write_and_flush(&mut *port, b"\nboot\n");
            let _ = request.ack.send(result);
            break;
        }
        if !drain_outbound(&mut *port, &out_rx)? {
            break;
        }
        if *cancel.borrow() {
            break;
        }

        let should_read = match port.bytes_to_read() {
            Ok(n) if n > 0 => true,
            Ok(_) => {
                idle_ticks = idle_ticks.saturating_add(1);
                if idle_ticks >= IDLE_READ_INTERVAL_TICKS {
                    idle_ticks = 0;
                    true
                } else {
                    false
                }
            }
            Err(_) => true,
        };

        if should_read {
            idle_ticks = 0;
            match port.read(&mut read_buf) {
                Ok(0) => break,
                Ok(n) => {
                    if in_tx.blocking_send(read_buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::TimedOut => {}
                Err(err) => return Err(err),
            }
        } else {
            match out_rx.recv_timeout(SERIAL_TX_POLL) {
                Ok(chunk) => {
                    write_and_flush(&mut *port, &chunk)?;
                }
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    Ok(())
}

fn drain_outbound(
    port: &mut dyn SerialPort,
    out_rx: &std_mpsc::Receiver<Vec<u8>>,
) -> io::Result<bool> {
    let mut wrote = false;
    loop {
        match out_rx.try_recv() {
            Ok(chunk) => {
                port.write_all(&chunk)?;
                wrote = true;
            }
            Err(std_mpsc::TryRecvError::Empty) => break,
            Err(std_mpsc::TryRecvError::Disconnected) => {
                if wrote {
                    port.flush()?;
                }
                return Ok(false);
            }
        }
    }
    if wrote {
        port.flush()?;
    }
    Ok(true)
}

fn write_and_flush(port: &mut dyn SerialPort, chunk: &[u8]) -> io::Result<()> {
    port.write_all(chunk)?;
    port.flush()
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() || rx.changed().await.is_err() {
            break;
        }
    }
}

fn is_ignored_port(port: &str, ignored_ports: &[String]) -> bool {
    ignored_ports.iter().any(|ignored| {
        let ignored = ignored.trim();
        if cfg!(windows) {
            ignored.eq_ignore_ascii_case(port)
        } else {
            ignored == port
        }
    })
}

fn open_error_detail(err: &serialport::Error) -> String {
    match err.kind() {
        serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied) => {
            if cfg!(windows) {
                format!("port busy or access denied ({err})")
            } else {
                format!("port busy or permission denied (check dialout/uucp group): {err}")
            }
        }
        _ => format!("open failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::time::timeout;

    use super::*;
    use crate::device::manifest::BoardManifest;

    #[tokio::test]
    async fn noisy_serial_input_is_bounded_and_recovers_on_the_next_line() {
        let mut data = vec![b'x'; MAX_LINE_BYTES * 10];
        data.extend_from_slice(b"hi chip board 1.0.0\nhi chip board 1.0.1\n");
        let mut reader = BufReader::with_capacity(250, &data[..]);
        let mut buf = Vec::new();
        assert_eq!(
            read_serial_line(&mut reader, &mut buf).await.unwrap(),
            MAX_LINE_BYTES + 1
        );
        buf.clear();
        read_serial_line(&mut reader, &mut buf).await.unwrap();
        assert_eq!(buf, b"hi chip board 1.0.1\n");
    }

    #[tokio::test]
    async fn scan_failure_invalidates_stale_targets_and_worker_panics_are_visible() {
        let m = DeviceManager::new(BoardManifest::embedded());
        publish_scan(
            &m,
            Ok(vec![PortSummary {
                port: "memory".into(),
                vid_pid: None,
                status: PortStatus::Busy,
                matching_boards: vec![],
                detail: None,
            }]),
        );
        assert_eq!(m.inventory().ports.len(), 1);
        publish_scan(&m, Err("enumeration failed".into()));
        assert!(m.inventory().ports.is_empty());
        assert_eq!(m.serial_health().1.as_deref(), Some("enumeration failed"));
        publish_scan(&m, Ok(vec![]));
        assert!(matches!(m.serial_health(), (Some(_), None)));
        observe_join(&m, tokio::spawn(async { panic!("fake worker") }).await);
        assert!(m.serial_health().1.unwrap().contains("fake worker"));
    }

    #[tokio::test]
    async fn writes_zero_bytes_before_valid_hi_even_with_noise() {
        let devices = DeviceManager::new(BoardManifest::embedded());
        let (host_side, dev_side) = tokio::io::duplex(4096);
        let (host_read, host_write) = tokio::io::split(host_side);
        let (mut dev_read, mut dev_write) = tokio::io::split(dev_side);
        let (_cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_stream(
            host_read,
            host_write,
            "COM-VIRT1".into(),
            devices.clone(),
            cancel_rx,
        ));

        // Send empty lines, logs, malformed lines, and invalid UTF-8 bytes before `hi`.
        dev_write.write_all(b"\r\nlog booting...\n").await.unwrap();
        dev_write
            .write_all(b"garbage line without verb\n")
            .await
            .unwrap();
        dev_write.write_all(b"hi missing_fields\n").await.unwrap();
        // Trimming before validation would hide boot noise at the edges.
        dev_write
            .write_all(b"hi chip board 0.1.7\x0c\n")
            .await
            .unwrap();
        dev_write
            .write_all(b"\xc2\xa0hi chip board dev\n")
            .await
            .unwrap();
        dev_write
            .write_all(b"hi esp8266-a1b2c3 esp8266-oled 0rl\x00l\xff|\x03\n")
            .await
            .unwrap();
        dev_write
            .write_all(b"hi esp8266-a1b2c3 esp8266-oled 0.1.7 hz=5\xff\n")
            .await
            .unwrap();
        dev_write.write_all(&[0xff, 0xfe, b'\n']).await.unwrap();
        dev_write.flush().await.unwrap();

        // Give the session loop plenty of time to process noise, then assert 0 bytes arrived.
        tokio::time::sleep(Duration::from_millis(40)).await;
        let mut probe = [0u8; 64];
        assert!(
            timeout(Duration::from_millis(30), dev_read.read(&mut probe))
                .await
                .is_err()
        );
        assert!(devices.inventory().devices.is_empty());

        // Now send a valid `hi` and verify the device attaches.
        dev_write
            .write_all(b"hi esp8266-a1b2c3 esp8266-oled 0.1.0\n")
            .await
            .unwrap();
        dev_write.flush().await.unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while devices.inventory().devices.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(devices.inventory().devices.len(), 1);

        // Close device side (EOF) and verify clean detach.
        drop(dev_write);
        drop(dev_read);
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert!(devices.inventory().devices.is_empty());
    }

    #[tokio::test]
    async fn spliced_hi_cannot_attach_or_reset_a_live_session() {
        let manager = DeviceManager::new(BoardManifest::embedded());
        let mut attached = manager.subscribe_attached();
        let (host, mut peer) = tokio::io::duplex(4096);
        let (reader, writer) = tokio::io::split(host);
        let (_cancel, cancel_rx) = watch::channel(false);
        let task = tokio::spawn(run_stream(
            reader,
            writer,
            "memory".into(),
            manager.clone(),
            cancel_rx,
        ));
        let hi = b"hi esp8266-a1b2c3 esp8266-oled 0.1.8 counted=1 evtms=1 max=128\r\n";
        peer.write_all(&hi[..32]).await.unwrap();
        tokio::task::yield_now().await;
        peer.write_all(hi).await.unwrap();
        // A bad frame alone must never grant the composer a writer.
        assert!(
            timeout(Duration::from_millis(100), attached.recv())
                .await
                .is_err()
        );
        assert!(manager.inventory().devices.is_empty());
        peer.write_all(hi).await.unwrap();
        let handle = timeout(Duration::from_secs(1), attached.recv())
            .await
            .unwrap()
            .unwrap();
        let inv = manager.inventory();
        assert_eq!(inv.devices.len(), 1);
        assert_eq!(inv.devices[0].fw_version, "0.1.8");
        assert!(handle.capabilities.counted && handle.capabilities.evtms);
        assert!(inv.updates.is_empty());

        // A button report proves that the same worker got past the bad re-hi.
        peer.write_all(&hi[..32]).await.unwrap();
        peer.write_all(hi).await.unwrap();
        peer.write_all(b"cfg rotation 90\n").await.unwrap();
        let event = timeout(Duration::from_secs(1), manager.next_device_config())
            .await
            .unwrap();
        assert!(manager.is_current(&handle.id, event.generation));
        assert!(attached.try_recv().is_err());
        peer.write_all(hi).await.unwrap();
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        let mut bytes = Vec::new();
        peer.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"bye\n");
        assert!(manager.inventory().devices.is_empty());
    }

    #[tokio::test]
    async fn applies_hi_overrides_and_encodes_all_frame_types() {
        let devices = DeviceManager::new(BoardManifest::embedded());
        let mut attached_rx = devices.subscribe_inventory();

        let (host_side, dev_side) = tokio::io::duplex(8192);
        let (host_read, host_write) = tokio::io::split(host_side);
        let (dev_read, mut dev_write) = tokio::io::split(dev_side);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_stream(
            host_read,
            host_write,
            "/dev/ttyUSB99".into(),
            devices.clone(),
            cancel_rx,
        ));

        dev_write
            .write_all(b"hi esp32-77 esp32-tdisplay 0.1.0 hz=20 max=64 entries=8 key=16 val=32 counted=1 evtms=1 want=host.,sys.cpu\n")
            .await
            .unwrap();
        dev_write.flush().await.unwrap();

        timeout(Duration::from_secs(1), attached_rx.recv())
            .await
            .unwrap()
            .unwrap();
        let active = devices.active_handles().pop().unwrap();
        assert_eq!(active.id, "esp32-77");
        assert_eq!(active.capabilities.hz, 20);
        assert_eq!(active.capabilities.max_entries, 8);
        assert_eq!(active.capabilities.max_key, 16);
        assert_eq!(active.capabilities.max_val, 32);
        assert!(active.capabilities.counted && active.capabilities.evtms);
        assert_eq!(active.capabilities.max_line, 64);
        assert_eq!(active.capabilities.want, vec!["host.", "sys.cpu"]);

        let mut snap_map = BTreeMap::new();
        snap_map.insert("host.name".into(), "workstation".into());
        snap_map.insert("sys.cpu".into(), "37".into());
        active.tx.send(DeviceFrame::Snap(snap_map)).await.unwrap();
        active
            .tx
            .send(DeviceFrame::Put {
                key: "sys.cpu".into(),
                value: "42".into(),
            })
            .await
            .unwrap();
        active
            .tx
            .send(DeviceFrame::Del {
                key: "sys.mem".into(),
            })
            .await
            .unwrap();
        active
            .tx
            .send(DeviceFrame::Evt {
                level: "warn".into(),
                key: "disk".into(),
                text: "95%".into(),
            })
            .await
            .unwrap();
        active.tx.send(DeviceFrame::Id).await.unwrap();
        active.tx.send(DeviceFrame::Bye).await.unwrap();

        let mut reader = BufReader::new(dev_read);
        let mut received = Vec::new();
        for _ in 0..9 {
            let mut line = String::new();
            let n = timeout(Duration::from_secs(1), reader.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0);
            assert!(line.len() <= 64);
            received.push(line);
        }

        assert_eq!(
            received,
            vec![
                "snap\n",
                "put host.name workstation\n",
                "put sys.cpu 37\n",
                "end\n",
                "put sys.cpu 42\n",
                "del sys.mem\n",
                "evt warn disk 95%\n",
                "id\n",
                "bye\n",
            ]
        );

        let _ = cancel_tx.send(true);
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert!(devices.inventory().devices.is_empty());
    }

    #[tokio::test]
    async fn detaches_cleanly_on_cancel_eof_and_re_hi() {
        // 1. Cancel signal detaches cleanly.
        let devices = DeviceManager::new(BoardManifest::embedded());
        let mut attached_rx = devices.subscribe_inventory();
        let (host_side, dev_side) = tokio::io::duplex(4096);
        let (host_read, host_write) = tokio::io::split(host_side);
        let (_dev_read, mut dev_write) = tokio::io::split(dev_side);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_stream(
            host_read,
            host_write,
            "COM99".into(),
            devices.clone(),
            cancel_rx,
        ));
        dev_write
            .write_all(b"hi rp2040-11 rp2040-matrix 0.1.0\n")
            .await
            .unwrap();
        timeout(Duration::from_secs(1), attached_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(devices.inventory().devices.len(), 1);

        cancel_tx.send(true).unwrap();
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        assert!(devices.inventory().devices.is_empty());

        // 2. Re-sending `hi` while live detaches cleanly so composer stops.
        let mut attached_rx = devices.subscribe_inventory();
        let (host_side, dev_side) = tokio::io::duplex(4096);
        let (host_read, host_write) = tokio::io::split(host_side);
        let (mut dev_read, mut dev_write) = tokio::io::split(dev_side);
        let (_cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_stream(
            host_read,
            host_write,
            "COM99".into(),
            devices.clone(),
            cancel_rx,
        ));
        dev_write
            .write_all(b"hi rp2040-11 rp2040-matrix 0.1.0\n")
            .await
            .unwrap();
        timeout(Duration::from_secs(1), attached_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(devices.inventory().devices.len(), 1);

        // Device reboots and re-sends `hi` while live.
        dev_write
            .write_all(b"hi rp2040-11 rp2040-matrix 0.1.0\n")
            .await
            .unwrap();
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        let mut bytes = Vec::new();
        dev_read.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"bye\n");
        assert!(devices.inventory().devices.is_empty());
    }

    #[tokio::test]
    async fn auto_update_triggers_only_after_confirmed_older_hi() {
        // 1. Candidate noise without `hi` never triggers auto-update, even when enabled.
        let devices = DeviceManager::new(BoardManifest::embedded());
        let empty_dir = tempfile::tempdir().unwrap();
        let (host_side, dev_side) = tokio::io::duplex(4096);
        let (host_read, host_write) = tokio::io::split(host_side);
        let (_dev_read, mut dev_write) = tokio::io::split(dev_side);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_stream_with_auto_update(
            host_read,
            host_write,
            "COM-VIRT-AUTO1".into(),
            devices.clone(),
            cancel_rx,
            true,
            Some(empty_dir.path().to_path_buf()),
        ));

        dev_write
            .write_all(b"random serial boot noise\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(devices.inventory().devices.is_empty());
        let _ = cancel_tx.send(true);
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();

        // 2. Confirmed older `hi` with `auto_update = false` leaves claim unclaimed.
        let (host_side, dev_side) = tokio::io::duplex(4096);
        let (host_read, host_write) = tokio::io::split(host_side);
        let (_dev_read, mut dev_write) = tokio::io::split(dev_side);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_stream_with_auto_update(
            host_read,
            host_write,
            "COM-VIRT-AUTO2".into(),
            devices.clone(),
            cancel_rx,
            false,
            Some(empty_dir.path().to_path_buf()),
        ));
        dev_write
            .write_all(b"hi esp8266-old esp8266-oled 0.0.9\n")
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while devices.inventory().devices.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let target_ver = devices
            .manifest()
            .by_id("esp8266-oled")
            .unwrap()
            .firmware_version
            .clone();
        assert_eq!(
            devices.update_available_for("esp8266-old").as_deref(),
            Some(target_ver.as_str())
        );
        let _ = cancel_tx.send(true);
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
        // Because auto_update was false, the (chip_id, target_ver) claim is still unused.
        assert!(devices.try_claim_auto_update("esp8266-old", &target_ver));

        // 3. Confirmed older `hi` with `auto_update = true` claims once and attempts update
        // (fails harmlessly at missing firmware_dir without opening any serial port).
        let (host_side, dev_side) = tokio::io::duplex(4096);
        let (host_read, host_write) = tokio::io::split(host_side);
        let (_dev_read, mut dev_write) = tokio::io::split(dev_side);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_stream_with_auto_update(
            host_read,
            host_write,
            "COM-VIRT-AUTO3".into(),
            devices.clone(),
            cancel_rx,
            true,
            Some(empty_dir.path().to_path_buf()),
        ));
        dev_write
            .write_all(b"hi esp8266-auto esp8266-oled 0.0.9\n")
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while devices.inventory().devices.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(devices.inventory().devices.len(), 1);
        // `run_stream_with_auto_update` already claimed `(esp8266-auto, target_ver)` synchronously after attach.
        assert!(!devices.try_claim_auto_update("esp8266-auto", &target_ver));
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = cancel_tx.send(true);
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn forwards_live_device_cfg_reports_without_detaching() {
        let devices = DeviceManager::new(BoardManifest::embedded());

        let (host_side, dev_side) = tokio::io::duplex(4096);
        let (host_read, host_write) = tokio::io::split(host_side);
        let (_dev_read, mut dev_write) = tokio::io::split(dev_side);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let task = tokio::spawn(run_stream(
            host_read,
            host_write,
            "COM-VIRT-CFG".into(),
            devices.clone(),
            cancel_rx,
        ));

        dev_write
            .write_all(b"hi esp32-btn esp32-tdisplay 0.1.3 faces=aurora,spark,focus\n")
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while devices.inventory().devices.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(devices.inventory().devices.len(), 1);

        dev_write
            .write_all(b"cfg rotation 90\ncfg face spark\ncfg invalid nope\n")
            .await
            .unwrap();

        let ev1 = timeout(Duration::from_secs(1), devices.next_device_config())
            .await
            .unwrap();
        assert_eq!(ev1.chip_id, "esp32-btn");
        assert_eq!(ev1.key, "cfg.rotation");
        assert_eq!(ev1.value, "90");

        let ev2 = timeout(Duration::from_secs(1), devices.next_device_config())
            .await
            .unwrap();
        assert_eq!(ev2.chip_id, "esp32-btn");
        assert_eq!(ev2.key, "cfg.face");
        assert_eq!(ev2.value, "spark");

        // Device stays live after config reports.
        assert_eq!(devices.inventory().devices.len(), 1);

        let _ = cancel_tx.send(true);
        timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn parses_freebsd_sysctl_usb_serial_metadata_and_enriches_ports() {
        let sample = "\
dev.uchcom.0.%desc: vendor 0x1a86 USB Serial, rev 1.10/2.64, addr 7
dev.uchcom.0.%pnpinfo: vendor=0x1a86 product=0x7523 devclass=0xff sernum=\"\" ttyname=U0 ttyports=1
dev.umodem.0.%desc: USB Single Serial
dev.umodem.0.%pnpinfo: vendor=0x1a86 product=0x55d4 sernum=\"ABC123\" ttyname=U1 ttyports=1
dev.uslcom.0.%desc: Dual CP2105
dev.uslcom.0.%pnpinfo: vendor=0x10c4 product=0xea60 ttyname=U2 ttyports=2
";
        let map = parse_freebsd_sysctl_usb_ports(sample);
        assert_eq!(map.len(), 4);
        assert_eq!(map["/dev/cuaU0"].vid, 0x1a86);
        assert_eq!(map["/dev/cuaU0"].pid, 0x7523);
        assert_eq!(map["/dev/cuaU1"].sernum.as_deref(), Some("ABC123"));
        assert_eq!(map["/dev/cuaU2.0"].vid, 0x10c4);
        assert_eq!(map["/dev/cuaU2.1"].pid, 0xea60);

        let mut ports = vec![
            SerialPortInfo {
                port_name: "/dev/cuaU0".into(),
                port_type: SerialPortType::Unknown,
            },
            SerialPortInfo {
                port_name: "/dev/cuau0".into(),
                port_type: SerialPortType::Unknown,
            },
        ];
        apply_freebsd_usb_meta(&mut ports, &map);
        match &ports[0].port_type {
            SerialPortType::UsbPort(u) => {
                assert_eq!((u.vid, u.pid), (0x1a86, 0x7523));
                assert!(u.product.as_deref().unwrap().contains("0x1a86"));
            }
            other => panic!("expected UsbPort, got {other:?}"),
        }
        assert!(matches!(ports[1].port_type, SerialPortType::Unknown));
    }
    #[tokio::test]
    async fn automatic_matrix_never_claims_or_schedules_an_update() {
        let devices = DeviceManager::new(BoardManifest::embedded());
        let mut inventory = devices.subscribe_inventory();
        let (host, mut peer) = tokio::io::duplex(4096);
        let (read, write) = tokio::io::split(host);
        let (tx, rx) = watch::channel(false);
        let task = tokio::spawn(run_stream_with_auto_update(
            read,
            write,
            "COM-VIRTUAL".into(),
            devices.clone(),
            rx,
            true,
            None,
        ));
        peer.write_all(b"hi rp2040-test rp2040-matrix 0.0.1\n")
            .await
            .unwrap();
        timeout(Duration::from_secs(2), inventory.recv())
            .await
            .unwrap()
            .unwrap();
        tx.send(true).unwrap();
        task.await.unwrap();
        assert!(devices.inner.lock().unwrap().attempted_updates.is_empty());
        assert!(devices.inventory().updates.is_empty());
    }
}
