//! Built-in OS telemetry sensor (CPU, RAM, disk, Windows/Linux GPU).
//!
//! Primes the CPU counter once at startup and discards the initial reading
//! so the first sample never reports a cold-prime 100% spike.

use std::time::{Duration, Instant};

use sysinfo::{Disks, System};
use tokio::sync::watch;

use crate::config::AlertsConfig;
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
    disk_mount: String,
    last_disk_refresh: Option<Instant>,
    cached_disk: Option<u8>,
}

impl SystemProbe {
    pub fn new_primed(disk_mount: String) -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let disks = Disks::new_with_refreshed_list();
        Self {
            sys,
            disks,
            disk_mount,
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

        let disk_due = self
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
            self.cached_disk = select_disk_usage(&mounts, &self.disk_mount);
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

/// Compute disk usage percentage for the explicitly selected filesystem mount point.
/// On immutable Linux systems where `/` is a read-only image mount (`composefs`/`overlay`/
/// `squashfs` with 0 available space), falls back to `/var` → `/sysroot` → `/home` → largest
/// real filesystem so `sys.disk` never falsely reports 100%.
pub(crate) fn select_disk_usage(
    mounts: &[(String, String, u64, u64)],
    target_mount: &str,
) -> Option<u8> {
    let norm_target = normalize_mount(target_mount);
    let exact = mounts
        .iter()
        .find(|(m, _, total, _)| *total > 0 && normalize_mount(m) == norm_target);

    let chosen = match exact {
        Some(entry) if norm_target == "/" && is_readonly_image_fs(&entry.1) && entry.3 == 0 => {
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

pub async fn run(
    store: SnapshotStore,
    interval: Duration,
    disk_mount: String,
    alerts: AlertsConfig,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut probe = SystemProbe::new_primed(disk_mount);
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
                let s = probe.sample();
                if let Some(v) = s.cpu {
                    let _ = store.set("sys.cpu", &v.to_string());
                }
                if let Some(v) = s.mem {
                    let _ = store.set("sys.mem", &v.to_string());
                }
                if let Some(v) = s.disk {
                    let _ = store.set("sys.disk", &v.to_string());
                }
                if let Some(v) = s.gpu {
                    let _ = store.set("sys.gpu", &v.to_string());
                }
                match monitor.evaluate(&s) {
                    Some(hot) => {
                        let _ = store.set("sys.hot", &hot);
                    }
                    None => {
                        let _ = store.del("sys.hot");
                    }
                }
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

    static QUERY: OnceLock<Mutex<Option<Query>>> = OnceLock::new();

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
        let query = guard.as_ref()?;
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

#[cfg(target_os = "linux")]
mod gpu {
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use super::parse_gpu_percent;

    const NVIDIA_MIN_INTERVAL: Duration = Duration::from_secs(1);

    enum LinuxGpuSource {
        /// AMD (and compatible DRM drivers) exposing `/sys/class/drm/card*/device/gpu_busy_percent`.
        Sysfs(Vec<PathBuf>),
        /// NVIDIA driver queried via `nvidia-smi` (throttled to <= 1 Hz).
        Nvidia(PathBuf, Mutex<Option<(Instant, Option<u8>)>>),
        /// No supported GPU telemetry source detected (zero per-tick overhead).
        None,
    }

    static SOURCE: OnceLock<LinuxGpuSource> = OnceLock::new();

    fn detect() -> LinuxGpuSource {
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
            return LinuxGpuSource::Sysfs(sysfs_paths);
        }

        for candidate in [
            "/usr/bin/nvidia-smi",
            "/usr/local/bin/nvidia-smi",
            "nvidia-smi",
        ] {
            let path = PathBuf::from(candidate);
            if let Some(val) = query_nvidia(&path) {
                return LinuxGpuSource::Nvidia(path, Mutex::new(Some((Instant::now(), Some(val)))));
            }
        }

        LinuxGpuSource::None
    }

    fn query_nvidia(bin: &PathBuf) -> Option<u8> {
        let output = Command::new(bin)
            .args([
                "--query-gpu=utilization.gpu",
                "--format=csv,noheader,nounits",
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        parse_gpu_percent(&String::from_utf8_lossy(&output.stdout))
    }

    pub fn capture() -> Option<u8> {
        match SOURCE.get_or_init(detect) {
            LinuxGpuSource::Sysfs(paths) => paths
                .iter()
                .filter_map(|p| std::fs::read_to_string(p).ok())
                .filter_map(|raw| parse_gpu_percent(&raw))
                .max(),
            LinuxGpuSource::Nvidia(bin, cache) => {
                let now = Instant::now();
                if let Ok(mut guard) = cache.lock() {
                    if let Some((at, val)) = *guard
                        && now.saturating_duration_since(at) < NVIDIA_MIN_INTERVAL
                    {
                        return val;
                    }
                    let val = query_nvidia(bin);
                    *guard = Some((now, val));
                    val
                } else {
                    query_nvidia(bin)
                }
            }
            LinuxGpuSource::None => None,
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod gpu {
    pub fn capture() -> Option<u8> {
        None
    }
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
    use super::{parse_gpu_percent, select_disk_usage};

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
        // Explicitly monitoring `/` picks 90%, NOT the 4 TB media drive!
        assert_eq!(select_disk_usage(&mounts, "/"), Some(90));
        // Explicitly monitoring `/mnt/media` (with or without trailing slash) picks 10%.
        assert_eq!(select_disk_usage(&mounts, "/mnt/media/"), Some(10));
        // Missing explicit mount falls back cleanly to largest non-empty mount.
        assert_eq!(select_disk_usage(&mounts, "/missing"), Some(10));

        // Immutable OSTree / Bluefin: `/` is a 100%-full read-only composefs/overlay,
        // so selecting `/` automatically falls back to `/var` (36%).
        let bluefin = vec![
            ("/".into(), "overlay".into(), 27_000_000, 0),
            ("/var".into(), "btrfs".into(), 464_000_000, 298_000_000),
            ("/boot".into(), "ext4".into(), 2_000_000, 1_200_000),
        ];
        assert_eq!(select_disk_usage(&bluefin, "/"), Some(35));
        assert_eq!(select_disk_usage(&bluefin, "/var"), Some(35));
    }
}
