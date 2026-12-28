//! Built-in OS telemetry sensor (CPU, RAM, disk, Windows/Linux GPU).
//!
//! Primes the CPU counter once at startup and discards the initial reading
//! so the first sample never reports a cold-prime 100% spike.

use std::time::{Duration, Instant};

use sysinfo::{Disks, System};
use tokio::sync::watch;

use crate::config::{AlertsConfig, DiskTarget};
use crate::sensor::alerts::ThresholdMonitor;
use crate::snapshot::SnapshotStore;

pub const DEFAULT_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const DISK_REFRESH_INTERVAL: Duration = Duration::from_secs(10);

pub struct SystemSample {
    pub cpu: Option<u8>,
    pub mem: Option<u8>,
    pub disk: Option<u8>,
    pub gpu: Option<u8>,
}

pub struct SystemProbe {
    sys: System,
    disks: Disks,
    disk_target: DiskTarget,
    last_disk_refresh: Option<Instant>,
    cached_disk: Option<u8>,
}

impl SystemProbe {
    pub fn new_primed(disk_target: DiskTarget) -> Self {
        gpu::ensure_watcher_started();
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let disks = Disks::new_with_refreshed_list();
        Self {
            sys,
            disks,
            disk_target,
            last_disk_refresh: None,
            cached_disk: None,
        }
    }

    pub fn sample(&mut self) -> SystemSample {
        let now = Instant::now();
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();

        let raw_cpu = self.sys.global_cpu_info().cpu_usage();
        let cpu = raw_cpu
            .is_finite()
            .then(|| raw_cpu.clamp(0.0, 100.0).round() as u8);

        let total_mem = self.sys.total_memory();
        let mem = (total_mem > 0)
            .then(|| ((self.sys.used_memory().saturating_mul(100)) / total_mem).min(100) as u8);

        let disk_due = gpu::take_disk_dirty()
            || self
                .last_disk_refresh
                .is_none_or(|t| now.saturating_duration_since(t) >= DISK_REFRESH_INTERVAL);
        if disk_due {
            self.disks.refresh_list();
            let mounts: Vec<(String, String, u64, u64)> = self
                .disks
                .list()
                .iter()
                .filter(|d| d.total_space() > 0)
                .map(|d| {
                    (
                        d.mount_point().to_string_lossy().into_owned(),
                        d.file_system().to_string_lossy().into_owned(),
                        d.total_space(),
                        d.available_space(),
                    )
                })
                .collect();
            self.cached_disk = select_disk_usage(&mounts, &self.disk_target);
            self.last_disk_refresh = Some(now);
        }
        let disk = self.cached_disk;

        let gpu = gpu::capture();

        SystemSample {
            cpu,
            mem,
            disk,
            gpu,
        }
    }
}

fn is_readonly_image_fs(fs: &str) -> bool {
    matches!(
        fs.trim().to_ascii_lowercase().as_str(),
        "overlay" | "overlayfs" | "composefs" | "squashfs" | "erofs" | "iso9660"
    )
}

/// An explicit mount must be present. Only automatic selection may fall back.
/// On immutable Linux systems where `/` is a read-only image mount (`composefs`/`overlay`/
/// `squashfs` with 0 available space), falls back to `/var` → `/sysroot` → `/home` → largest
/// real filesystem so `sys.disk` never falsely reports 100%.
pub(crate) fn select_disk_usage(
    mounts: &[(String, String, u64, u64)],
    target: &DiskTarget,
) -> Option<u8> {
    let norm_target = normalize_mount(&target.mount);
    let exact = mounts
        .iter()
        .find(|(m, _, total, _)| *total > 0 && normalize_mount(m) == norm_target);

    let chosen = match exact {
        None if target.explicit => return None,
        Some(entry)
            if !target.explicit
                && norm_target == "/"
                && is_readonly_image_fs(&entry.1)
                && entry.3 == 0 =>
        {
            ["/var", "/sysroot", "/home"]
                .iter()
                .find_map(|cand| {
                    mounts.iter().find(|(m, fs, total, _)| {
                        *total > 0 && !is_readonly_image_fs(fs) && normalize_mount(m) == *cand
                    })
                })
                .or_else(|| {
                    mounts
                        .iter()
                        .filter(|(_, fs, total, _)| *total > 0 && !is_readonly_image_fs(fs))
                        .max_by_key(|(_, _, total, _)| *total)
                })
                .unwrap_or(entry)
        }
        Some(entry) => entry,
        None => mounts
            .iter()
            .filter(|(_, fs, total, _)| *total > 0 && !is_readonly_image_fs(fs))
            .max_by_key(|(_, _, total, _)| *total)
            .or_else(|| {
                mounts
                    .iter()
                    .filter(|(_, _, total, _)| *total > 0)
                    .max_by_key(|(_, _, total, _)| *total)
            })?,
    };
    let used = chosen.2.saturating_sub(chosen.3);
    Some(((used.saturating_mul(100)) / chosen.2).min(100) as u8)
}

fn normalize_mount(m: &str) -> String {
    let trimmed = m.trim();
    if trimmed == "/" {
        return "/".into();
    }
    let without_trailing = trimmed.trim_end_matches(['/', '\\']);
    if without_trailing.len() == 2 && without_trailing.ends_with(':') {
        format!("{}\\", without_trailing.to_ascii_uppercase())
    } else if cfg!(windows) {
        without_trailing.to_ascii_uppercase()
    } else {
        without_trailing.to_string()
    }
}

fn publish_sample(store: &SnapshotStore, s: &SystemSample, hot: Option<&str>, had_gpu: &mut bool) {
    let [cpu, mem, disk, gpu] = [s.cpu, s.mem, s.disk, s.gpu].map(|v| v.map(|n| n.to_string()));
    let mut updates = vec![("sys.disk", disk.as_deref()), ("sys.hot", hot)];
    if cpu.is_some() {
        updates.push(("sys.cpu", cpu.as_deref()));
    }
    if mem.is_some() {
        updates.push(("sys.mem", mem.as_deref()));
    }
    // Withdraw our last GPU reading on loss, leaving producer-only hosts alone.
    if gpu.is_some() || *had_gpu {
        updates.push(("sys.gpu", gpu.as_deref()));
    }
    match store.publish_sample_at(&updates, Instant::now()) {
        Ok(_) => *had_gpu = gpu.is_some(),
        Err(reason) => eprintln!("suzu: sample publication failed: {reason}"),
    }
}

pub async fn run(
    store: SnapshotStore,
    interval: Duration,
    disk_target: DiskTarget,
    alerts: AlertsConfig,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut probe = tokio::task::spawn_blocking(move || SystemProbe::new_primed(disk_target))
        .await
        .expect("sensor initialization failed");
    let mut had_gpu = false;
    let mut monitor = ThresholdMonitor::new(alerts);
    // Wait one short prime window before publishing the first real CPU delta.
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        _ = shutdown.changed() => return,
    }

    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let (next,s) = tokio::task::spawn_blocking(move ||{
                    let sample = probe.sample();
                    (probe,sample)
                }).await.expect("sensor sampling failed");
                probe=next;
                let hot=monitor.evaluate(&s);
                publish_sample(&store,&s,hot.as_deref(),&mut had_gpu);
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return;
                }
            }
        }
    }
}

#[cfg(windows)]
mod gpu {
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PdhAddEnglishCounterW, PdhCloseQuery,
        PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    };

    const COUNTER_PATH: &str = "\\GPU Engine(*)\\Utilization Percentage";

    struct Query {
        query: usize,
        counter: usize,
    }

    impl Drop for Query {
        fn drop(&mut self) {
            unsafe {
                let _ = PdhCloseQuery(self.query as *mut _);
            }
        }
    }

    static QUERY: OnceLock<Mutex<Option<Query>>> = OnceLock::new();

    pub fn ensure_watcher_started() {}

    pub fn take_disk_dirty() -> bool {
        false
    }

    pub fn capture() -> Option<u8> {
        let slot = QUERY.get_or_init(|| Mutex::new(None));
        let mut guard = slot.lock().ok()?;
        if guard.is_none() {
            let mut query = std::ptr::null_mut();
            let mut counter = std::ptr::null_mut();
            let path: Vec<u16> = COUNTER_PATH.encode_utf16().chain(Some(0)).collect();
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                    return None;
                }
                if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
            }
            *guard = Some(Query {
                query: query as usize,
                counter: counter as usize,
            });
        }
        let result = {
            let query = guard.as_ref()?;
            unsafe { read_pdh_3d_utilization(query) }
        };
        if result.is_none() {
            // Reset the PDH handle so driver updates, TDR resets, or hot-plugged
            // GPUs recover automatically on the next sample.
            *guard = None;
        }
        result
    }

    unsafe fn read_pdh_3d_utilization(query: &Query) -> Option<u8> {
        unsafe {
            if PdhCollectQueryData(query.query as *mut _) != 0 {
                return None;
            }
            let mut size = 0;
            let mut count = 0;
            if PdhGetFormattedCounterArrayW(
                query.counter as *mut _,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            ) != 0x8000_07D2
            {
                return None;
            }
            let mut bytes = vec![0u8; size as usize];
            let items = bytes.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(
                query.counter as *mut _,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                items,
            ) != 0
            {
                return None;
            }
            let mut sum = 0.0;
            for i in 0..count as usize {
                let item = &*items.add(i);
                let mut len = 0;
                while *item.szName.add(len) != 0 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len))
                    .to_ascii_lowercase();
                if name.contains("engtype_3d") && item.FmtValue.CStatus == 0 {
                    sum += item.FmtValue.Anonymous.doubleValue;
                }
            }
            Some(sum.clamp(0.0, 100.0).round() as u8)
        }
    }
}

#[cfg(any(target_os = "linux", test))]
enum Observation {
    Fresh(Option<u8>),
    Cached(Option<u8>),
}

#[cfg(any(target_os = "linux", test))]
fn cached_probe(
    last: &mut Option<(Instant, Option<u8>)>,
    now: Instant,
    query: impl FnOnce() -> Option<u8>,
) -> Observation {
    if let Some((at, value)) = *last
        && now.saturating_duration_since(at) < Duration::from_secs(1)
    {
        return Observation::Cached(value);
    }
    let value = query();
    *last = Some((now, value));
    Observation::Fresh(value)
}

#[cfg(target_os = "linux")]
mod gpu {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, Once, OnceLock};
    use std::time::{Duration, Instant};

    use super::{classify_uevent, parse_gpu_percent};

    const REPROBE_INTERVAL: Duration = Duration::from_secs(10);
    const FAILURE_RESET_THRESHOLD: u8 = 3;
    const NETLINK_KOBJECT_UEVENT: libc::c_int = 15;

    static GPU_DIRTY: AtomicBool = AtomicBool::new(false);
    static DISK_DIRTY: AtomicBool = AtomicBool::new(false);
    static UEVENT_WATCHER: Once = Once::new();

    enum LinuxGpuSource {
        /// AMD (and compatible DRM drivers) exposing `/sys/class/drm/card*/device/gpu_busy_percent`.
        Sysfs(Vec<PathBuf>),
        /// NVIDIA driver queried via `nvidia-smi` (throttled to <= 1 Hz).
        Nvidia {
            bin: PathBuf,
            last_read: Option<(Instant, Option<u8>)>,
        },
    }

    struct LinuxGpuState {
        source: Option<LinuxGpuSource>,
        next_reprobe: Instant,
        consecutive_failures: u8,
    }

    static STATE: OnceLock<Mutex<LinuxGpuState>> = OnceLock::new();

    /// Start a single zero-dependency Linux kernel `NETLINK_KOBJECT_UEVENT` listener
    /// so delayed driver initialization (e.g. NVIDIA `/dev/nvidiactl` appearing after
    /// boot), eGPU hot-plugs, and block device changes trigger immediate re-probing.
    pub fn ensure_watcher_started() {
        UEVENT_WATCHER.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("suzu-uevent".into())
                .spawn(run_uevent_watcher);
        });
    }

    pub fn take_disk_dirty() -> bool {
        DISK_DIRTY.swap(false, Ordering::AcqRel)
    }

    fn run_uevent_watcher() {
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
                NETLINK_KOBJECT_UEVENT,
            )
        };
        if fd < 0 {
            return;
        }
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        addr.nl_pid = 0;
        addr.nl_groups = 1; // kernel uevents multicast group

        let bound = unsafe {
            libc::bind(
                fd,
                (&addr as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if bound < 0 {
            unsafe {
                libc::close(fd);
            }
            return;
        }

        let mut buf = [0u8; 4096];
        loop {
            let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if n == 0 {
                break;
            }
            let effects = classify_uevent(&buf[..n as usize]);
            if effects.gpu_changed {
                GPU_DIRTY.store(true, Ordering::Release);
            }
            if effects.disk_changed {
                DISK_DIRTY.store(true, Ordering::Release);
            }
        }
        unsafe {
            libc::close(fd);
        }
    }

    fn detect() -> Option<LinuxGpuSource> {
        let mut sysfs_paths = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if !name_str.starts_with("card") || name_str.contains('-') {
                    continue;
                }
                let busy = entry.path().join("device/gpu_busy_percent");
                if let Ok(raw) = std::fs::read_to_string(&busy)
                    && parse_gpu_percent(&raw).is_some()
                {
                    sysfs_paths.push(busy);
                }
            }
        }
        if !sysfs_paths.is_empty() {
            sysfs_paths.sort();
            return Some(LinuxGpuSource::Sysfs(sysfs_paths));
        }

        // Gate `nvidia-smi` probing on `/dev/nvidiactl` so non-NVIDIA hosts and
        // early-boot ticks before the NVIDIA kernel module loads never spawn a process.
        if Path::new("/dev/nvidiactl").exists() {
            for candidate in [
                "/usr/bin/nvidia-smi",
                "/usr/local/bin/nvidia-smi",
                "nvidia-smi",
            ] {
                let path = PathBuf::from(candidate);
                if path.is_absolute() && !path.is_file() {
                    continue;
                }
                if let Some(val) = query_nvidia(&path) {
                    return Some(LinuxGpuSource::Nvidia {
                        bin: path,
                        last_read: Some((Instant::now(), Some(val))),
                    });
                }
            }
        }

        None
    }

    fn query_nvidia(bin: &Path) -> Option<u8> {
        let mut cmd = Command::new(bin);
        cmd.args([
            "--query-gpu=utilization.gpu",
            "--format=csv,noheader,nounits",
        ]);
        run_probe(&mut cmd, Duration::from_millis(500))
    }

    fn run_probe(cmd: &mut Command, limit: Duration) -> Option<u8> {
        use std::io::Read;
        use std::process::Stdio;
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + limit;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => {
                    // Only the first few lines of numeric output are needed.
                    let mut output = String::new();
                    child
                        .stdout
                        .take()?
                        .take(4096)
                        .read_to_string(&mut output)
                        .ok()?;
                    return parse_gpu_percent(&output);
                }
                Ok(Some(_)) => return None,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }

    #[test]
    fn probe_handles_success_failure_and_deadline() {
        assert_eq!(
            run_probe(
                Command::new("printf").arg("15\\n90"),
                Duration::from_secs(1)
            ),
            Some(90)
        );
        assert_eq!(
            run_probe(&mut Command::new("false"), Duration::from_secs(1)),
            None
        );
        let start = Instant::now();
        assert_eq!(
            run_probe(Command::new("sleep").arg("5"), Duration::from_millis(50)),
            None
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    pub fn capture() -> Option<u8> {
        let now = Instant::now();
        let slot = STATE.get_or_init(|| {
            Mutex::new(LinuxGpuState {
                source: None,
                next_reprobe: now,
                consecutive_failures: 0,
            })
        });
        let mut guard = slot.lock().ok()?;

        let uevent_dirty = GPU_DIRTY.swap(false, Ordering::AcqRel);
        if uevent_dirty || (guard.source.is_none() && now >= guard.next_reprobe) {
            guard.source = detect();
            guard.consecutive_failures = 0;
            guard.next_reprobe = now + REPROBE_INTERVAL;
        }

        let reading = match guard.source.as_mut() {
            Some(LinuxGpuSource::Sysfs(paths)) => paths
                .iter()
                .filter_map(|p| std::fs::read_to_string(p).ok())
                .filter_map(|raw| parse_gpu_percent(&raw))
                .max(),
            Some(LinuxGpuSource::Nvidia { bin, last_read }) => {
                match super::cached_probe(last_read, now, || query_nvidia(bin)) {
                    super::Observation::Cached(value) => return value,
                    super::Observation::Fresh(value) => value,
                }
            }
            None => None,
        };

        if reading.is_some() {
            guard.consecutive_failures = 0;
        } else if guard.source.is_some() {
            guard.consecutive_failures = guard.consecutive_failures.saturating_add(1);
            if guard.consecutive_failures >= FAILURE_RESET_THRESHOLD {
                // GPU removed or driver reloaded — drop stale handle and allow re-detection.
                guard.source = None;
                guard.consecutive_failures = 0;
                guard.next_reprobe = now + REPROBE_INTERVAL;
            }
        }

        reading
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod gpu {
    pub fn ensure_watcher_started() {}

    pub fn take_disk_dirty() -> bool {
        false
    }

    pub fn capture() -> Option<u8> {
        None
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Default, PartialEq, Eq)]
struct UeventEffects {
    gpu_changed: bool,
    disk_changed: bool,
}

#[cfg(any(target_os = "linux", test))]
fn classify_uevent(payload: &[u8]) -> UeventEffects {
    let mut effects = UeventEffects::default();
    for raw in payload.split(|&b| b == 0) {
        let Ok(line) = std::str::from_utf8(raw) else {
            continue;
        };
        if let Some(sub) = line.strip_prefix("SUBSYSTEM=") {
            if matches!(sub, "drm" | "pci" | "nvidia") {
                effects.gpu_changed = true;
            } else if sub == "block" {
                effects.disk_changed = true;
            }
        } else if let Some(dev) = line.strip_prefix("DEVNAME=") {
            if dev.starts_with("nvidia") || dev.starts_with("dri/") {
                effects.gpu_changed = true;
            }
        } else if let Some(drv) = line.strip_prefix("DRIVER=")
            && matches!(drv, "nvidia" | "amdgpu" | "i915" | "xe" | "nouveau")
        {
            effects.gpu_changed = true;
        }
    }
    effects
}

#[cfg(any(target_os = "linux", test))]
fn parse_gpu_percent(raw: &str) -> Option<u8> {
    raw.lines()
        .filter_map(|line| {
            let trimmed = line.trim().trim_end_matches('%').trim();
            let val: f32 = trimmed.parse().ok()?;
            val.is_finite().then(|| val.clamp(0.0, 100.0).round() as u8)
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::{
        DiskTarget, SnapshotStore, SystemSample, UeventEffects, classify_uevent, parse_gpu_percent,
        publish_sample, select_disk_usage,
    };
    use crate::config::Config;

    #[test]
    fn classifies_linux_uevents_for_gpu_and_block_changes() {
        assert_eq!(
            classify_uevent(
                b"add@/devices/virtual/misc/nvidiactl\0ACTION=add\0SUBSYSTEM=misc\0DEVNAME=nvidiactl\0"
            ),
            UeventEffects {
                gpu_changed: true,
                disk_changed: false,
            }
        );
        assert_eq!(
            classify_uevent(
                b"add@/devices/pci0000:00/drm/card1\0SUBSYSTEM=drm\0DEVNAME=dri/card1\0"
            ),
            UeventEffects {
                gpu_changed: true,
                disk_changed: false,
            }
        );
        assert_eq!(
            classify_uevent(b"add@/devices/pci0000:00/0000:01:00.0\0DRIVER=amdgpu\0"),
            UeventEffects {
                gpu_changed: true,
                disk_changed: false,
            }
        );
        assert_eq!(
            classify_uevent(b"change@/devices/pci0000:00/block/nvme0n1\0SUBSYSTEM=block\0"),
            UeventEffects {
                gpu_changed: false,
                disk_changed: true,
            }
        );
        assert_eq!(
            classify_uevent(b"add@/devices/virtual/input/input4\0SUBSYSTEM=input\0"),
            UeventEffects::default()
        );
    }

    #[test]
    fn parses_single_multi_and_invalid_gpu_outputs() {
        assert_eq!(parse_gpu_percent("0\n"), Some(0));
        assert_eq!(parse_gpu_percent(" 42 \n"), Some(42));
        assert_eq!(parse_gpu_percent("15\n88\n32\n"), Some(88));
        assert_eq!(parse_gpu_percent("104.2%\n"), Some(100));
        assert_eq!(parse_gpu_percent("[N/A]\n"), None);
        assert_eq!(parse_gpu_percent(""), None);
    }

    #[test]
    fn disk_selection_prefers_explicit_or_root_mount_over_larger_data_drive() {
        let mounts = vec![
            ("/".into(), "ext4".into(), 100_000, 10_000), // 90% full root SSD
            ("/mnt/media".into(), "ext4".into(), 4_000_000, 3_600_000), // 10% full huge media drive
        ];
        let explicit = |path: &str| {
            Config {
                disk_mount: Some(path.into()),
                ..Config::default()
            }
            .disk_target()
        };
        let automatic = |path: &str| DiskTarget {
            mount: path.into(),
            explicit: false,
        };
        assert_eq!(select_disk_usage(&mounts, &explicit("/")), Some(90));
        assert_eq!(
            select_disk_usage(&mounts, &explicit(" /mnt/media/ ")),
            Some(10)
        );
        assert_eq!(select_disk_usage(&mounts, &explicit("/missing")), None);
        assert_eq!(select_disk_usage(&mounts, &automatic("/missing")), Some(10));
        assert!(!explicit("  ").explicit);

        // Immutable OSTree / Bluefin: `/` is a 100%-full read-only composefs/overlay,
        // so automatic selection can fall back to /var.
        let bluefin = vec![
            ("/".into(), "overlay".into(), 27_000_000, 0),
            ("/var".into(), "btrfs".into(), 464_000_000, 298_000_000),
            ("/boot".into(), "ext4".into(), 2_000_000, 1_200_000),
        ];
        assert_eq!(select_disk_usage(&bluefin, &automatic("/")), Some(35));
        assert_eq!(select_disk_usage(&bluefin, &explicit("/")), Some(100));
        assert_eq!(select_disk_usage(&bluefin, &explicit("/var")), Some(35));
    }

    #[test]
    fn gpu_loss_withdraws_only_a_previously_sampled_gpu() {
        let cfg = Config::default();
        let store = SnapshotStore::new(
            "test".into(),
            cfg.ttl_secs.clone(),
            cfg.overlay_duration(),
            &cfg.keys,
        );
        let mut sample = SystemSample {
            cpu: Some(20),
            mem: Some(15),
            gpu: None,
            disk: Some(30),
        };
        let mut had_gpu = false;
        store.set("sys.gpu", "producer").unwrap();
        publish_sample(&store, &sample, None, &mut had_gpu);
        assert_eq!(store.current().metrics["sys.gpu"], "producer");
        sample.gpu = Some(92);
        publish_sample(&store, &sample, Some("gpu"), &mut had_gpu);
        let snap = store.current();
        assert_eq!(snap.metrics["sys.gpu"], "92");
        publish_sample(&store, &sample, Some("gpu"), &mut had_gpu);
        assert!(std::sync::Arc::ptr_eq(&snap, &store.current()));
        sample.gpu = None;
        publish_sample(&store, &sample, None, &mut had_gpu);
        assert!(!store.current().metrics.contains_key("sys.gpu"));
        assert!(!store.current().metrics.contains_key("sys.hot"));
    }

    #[test]
    fn unavailable_disk_withdraws_old_value_and_recovers_on_remount() {
        let cfg = Config {
            disk_mount: Some("/data".into()),
            ..Config::default()
        };
        let store = SnapshotStore::new(
            "test".into(),
            cfg.ttl_secs.clone(),
            cfg.overlay_duration(),
            &cfg.keys,
        );
        let target = cfg.disk_target();
        for (total, free, expected) in [(100, 5, Some("95")), (0, 0, None), (100, 75, Some("25"))] {
            let mounts = [
                ("/data".into(), "ext4".into(), total, free),
                ("/".into(), "ext4".into(), 500, 100),
            ];
            publish_sample(
                &store,
                &SystemSample {
                    disk: select_disk_usage(&mounts, &target),
                    cpu: None,
                    mem: None,
                    gpu: None,
                },
                None,
                &mut false,
            );
            assert_eq!(
                store.current().metrics.get("sys.disk").map(String::as_str),
                expected
            );
        }
    }
    #[test]
    fn cached_misses_do_not_count_as_new_probe_attempts() {
        use super::{Observation, cached_probe};
        let now = std::time::Instant::now();
        for interval in [10, 100, 500] {
            let mut cache = None;
            let mut attempts = 0;
            for ms in (0..3000).step_by(interval) {
                let observation = cached_probe(
                    &mut cache,
                    now + std::time::Duration::from_millis(ms),
                    || None,
                );
                match observation {
                    Observation::Fresh(v) => {
                        assert!(v.is_none());
                        attempts += 1;
                    }
                    Observation::Cached(v) => assert!(v.is_none()),
                }
            }
            assert_eq!(attempts, 3);
        }
    }
}
