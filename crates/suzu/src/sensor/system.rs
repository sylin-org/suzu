//! Built-in OS telemetry sensor (CPU, RAM, disk, Windows GPU).
//!
//! Primes the CPU counter once at startup and discards the initial reading
//! so the first sample never reports a cold-prime 100% spike.

use std::time::Duration;

use sysinfo::{Disks, System};
use tokio::sync::watch;

use crate::snapshot::SnapshotStore;

pub const DEFAULT_SAMPLE_INTERVAL: Duration = Duration::from_secs(2);

pub struct SystemSample {
    pub cpu: Option<u8>,
    pub mem: Option<u8>,
    pub disk: Option<u8>,
    pub gpu: Option<u8>,
}

pub struct SystemProbe {
    sys: System,
    disks: Disks,
}

impl SystemProbe {
    pub fn new_primed() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let disks = Disks::new_with_refreshed_list();
        Self { sys, disks }
    }

    pub fn sample(&mut self) -> SystemSample {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.disks.refresh_list();

        let raw_cpu = self.sys.global_cpu_info().cpu_usage();
        let cpu = raw_cpu
            .is_finite()
            .then(|| raw_cpu.clamp(0.0, 100.0).round() as u8);

        let total_mem = self.sys.total_memory();
        let mem = (total_mem > 0)
            .then(|| ((self.sys.used_memory().saturating_mul(100)) / total_mem).min(100) as u8);

        let disk = self
            .disks
            .list()
            .iter()
            .filter(|d| d.total_space() > 0)
            .max_by_key(|d| d.total_space())
            .map(|d| {
                let used = d.total_space().saturating_sub(d.available_space());
                ((used.saturating_mul(100)) / d.total_space()).min(100) as u8
            });

        let gpu = gpu::capture();

        SystemSample {
            cpu,
            mem,
            disk,
            gpu,
        }
    }
}

pub async fn run(store: SnapshotStore, interval: Duration, mut shutdown: watch::Receiver<bool>) {
    let mut probe = SystemProbe::new_primed();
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

#[cfg(not(windows))]
mod gpu {
    pub fn capture() -> Option<u8> {
        None
    }
}
