//! Isolated offline demonstration (`suzu demo`).
//!
//! Spawns a completely self-contained loopback server on an ephemeral port
//! (`127.0.0.1:0`, zero serial port discovery, zero `suzu.toml` reads/writes)
//! and drives a synthetic storyboard covering:
//! 1. Normal telemetry
//! 2. Work in progress (`running` + `waiting` priority + `done` completion)
//! 3. Hot threshold (`sys.hot`) & timed warning overlay
//! 4. Recovery (`ok` overlay + cooled metrics)
//! 5. Quiet / idle behavior

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::TcpListener;
use tokio::sync::watch;

use suzu::config::Config;
use suzu::device::DeviceManager;
use suzu::device::manifest::BoardManifest;
use suzu::device::pulse;
use suzu::ingest::http_api::{self, ApiState};
use suzu::ingest::http_app;
use suzu::snapshot::{ActivityState, EventLevel, SnapshotStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoStage {
    Monitoring,
    ProgressRunning,
    ProgressWaiting,
    ProgressDone,
    HotAndWarn,
    Recovery,
    Idle,
}

impl DemoStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Monitoring => "Normal telemetry",
            Self::ProgressRunning => "Work in progress (running)",
            Self::ProgressWaiting => "Work in progress (waiting for input)",
            Self::ProgressDone => "Completion overlay",
            Self::HotAndWarn => "Hot threshold & warning",
            Self::Recovery => "Recovery",
            Self::Idle => "Idle / quiet",
        }
    }
}

pub const DEMO_STEPS: usize = 24;

/// Apply one deterministic synthetic storyboard tick (0..DEMO_STEPS) to `store`.
pub fn apply_step(store: &SnapshotStore, step: usize) -> DemoStage {
    match step % DEMO_STEPS {
        // 1. Calm normal telemetry
        0 => {
            let _ = store.set("cfg.quiet", "0");
            let _ = store.del("sys.hot");
            let _ = store.set("sys.cpu", "24");
            let _ = store.set("sys.mem", "46");
            let _ = store.set("sys.disk", "61");
            let _ = store.set("sys.gpu", "16");
            DemoStage::Monitoring
        }
        1 => {
            let _ = store.set("sys.cpu", "29");
            let _ = store.set("sys.mem", "47");
            let _ = store.set("sys.gpu", "19");
            DemoStage::Monitoring
        }
        2 => {
            let _ = store.set("sys.cpu", "26");
            let _ = store.set("sys.gpu", "18");
            DemoStage::Monitoring
        }
        // 2. Work in progress: running -> waiting wins -> done overlay
        3 => {
            let _ = store.set("sys.cpu", "54");
            let _ = store.set("sys.mem", "52");
            let _ = store.set_activity(
                "build",
                ActivityState::Running,
                "Compiling workspace",
                Some(25),
            );
            DemoStage::ProgressRunning
        }
        4 => {
            let _ = store.set("sys.cpu", "68");
            let _ = store.set_activity(
                "build",
                ActivityState::Running,
                "Running unit tests",
                Some(58),
            );
            DemoStage::ProgressRunning
        }
        5 => {
            let _ = store.set("sys.cpu", "42");
            let _ = store.set_activity("agent", ActivityState::Waiting, "Approve deploy?", None);
            DemoStage::ProgressWaiting
        }
        6 | 7 => {
            let _ = store.set("sys.cpu", "38");
            DemoStage::ProgressWaiting
        }
        8 => {
            let _ = store.clear_activity("agent");
            let _ = store.set("sys.cpu", "64");
            let _ = store.set_activity(
                "build",
                ActivityState::Running,
                "Packaging release",
                Some(92),
            );
            DemoStage::ProgressRunning
        }
        9 => {
            let _ = store.set("sys.cpu", "35");
            let _ = store.finish_activity("build", EventLevel::Ok, "Release ready");
            DemoStage::ProgressDone
        }
        10 | 11 => {
            let _ = store.set("sys.cpu", "32");
            DemoStage::ProgressDone
        }
        // 3. Hot threshold (blinking 94% CPU + black/orange pane) & warning overlay
        12 => {
            let _ = store.set("sys.cpu", "94");
            let _ = store.set("sys.mem", "78");
            let _ = store.set("sys.gpu", "82");
            let _ = store.set("sys.hot", "cpu");
            DemoStage::HotAndWarn
        }
        13 | 14 => {
            let _ = store.set("sys.cpu", "96");
            let _ = store.set("sys.hot", "cpu");
            DemoStage::HotAndWarn
        }
        15 => {
            let _ = store.set("sys.cpu", "92");
            let _ = store.set("sys.disk", "91");
            let _ = store.set("sys.hot", "cpu,disk");
            let _ = store.emit(EventLevel::Warn, "backup.space", "Scratch volume at 91%");
            DemoStage::HotAndWarn
        }
        16 | 17 => {
            let _ = store.set("sys.cpu", "91");
            DemoStage::HotAndWarn
        }
        // 4. Recovery
        18 => {
            let _ = store.set("sys.cpu", "31");
            let _ = store.set("sys.mem", "49");
            let _ = store.set("sys.disk", "62");
            let _ = store.set("sys.gpu", "14");
            let _ = store.del("sys.hot");
            let _ = store.emit(EventLevel::Ok, "backup.space", "Cleaned — disk at 62%");
            DemoStage::Recovery
        }
        19 | 20 => {
            let _ = store.set("sys.cpu", "25");
            DemoStage::Recovery
        }
        // 5. Idle & quiet behavior
        21 => {
            let _ = store.del("sys.cpu");
            let _ = store.del("sys.mem");
            let _ = store.del("sys.disk");
            let _ = store.del("sys.gpu");
            let _ = store.del("sys.hot");
            let _ = store.set("cfg.quiet", "1");
            DemoStage::Idle
        }
        _ => DemoStage::Idle,
    }
}

pub struct DemoServer {
    pub addr: SocketAddr,
    pub store: SnapshotStore,
    shutdown_tx: watch::Sender<bool>,
    server_task: tokio::task::JoinHandle<()>,
    sweep_task: tokio::task::JoinHandle<()>,
}

impl DemoServer {
    /// Start an isolated demo HTTP server on an ephemeral loopback port (`127.0.0.1:0`).
    /// Never enumerates serial ports and never reads or writes `suzu.toml`.
    pub async fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("failed to bind ephemeral loopback port for suzu demo")?;
        let addr = listener.local_addr()?;

        let cfg = Config {
            listen: addr.to_string(),
            host_name: Some("demo-workstation".into()),
            overlay_secs: 3,
            auto_update: false,
            ..Config::default()
        };

        let store = SnapshotStore::new(
            "demo-workstation".into(),
            cfg.ttl_secs.clone(),
            cfg.overlay_duration(),
            &cfg.keys,
        );
        // Embedded catalog only, zero serial discovery tasks spawned.
        let devices = DeviceManager::new(BoardManifest::embedded());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let sweep_store = store.clone();
        let mut sweep_shut = shutdown_rx.clone();
        let sweep_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(500));
            loop {
                tokio::select! {
                    _ = interval.tick() => { sweep_store.sweep(); }
                    changed = sweep_shut.changed() => {
                        if changed.is_err() || *sweep_shut.borrow() { break; }
                    }
                }
            }
        });

        let api_router = http_api::router(ApiState {
            store: store.clone(),
            devices,
            config: Arc::new(Mutex::new((cfg, None))),
            firmware_dir: None,
            shutdown: shutdown_rx.clone(),
            started_at_unix_ms: http_api::unix_now_ms(),
        });
        let app = api_router
            .merge(http_app::router())
            .merge(http_app::favicon_only());

        let mut http_shut = shutdown_rx.clone();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = http_shut.changed().await;
                })
                .await;
        });

        Ok(Self {
            addr,
            store,
            shutdown_tx,
            server_task,
            sweep_task,
        })
    }

    pub async fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = tokio::join!(self.server_task, self.sweep_task);
    }
}

pub async fn run(web: bool, no_open: bool, once: bool, step_ms: u64) -> Result<()> {
    let demo = DemoServer::start().await?;
    let addr = demo.addr;
    let app_url = format!("http://{addr}/app/");
    let step_dur = Duration::from_millis(step_ms.clamp(100, 10_000));

    let driver_store = demo.store.clone();
    let (driver_stop_tx, mut driver_stop_rx) = watch::channel(false);
    let driver_task = tokio::spawn(async move {
        let mut step = 0usize;
        let mut last_stage = None;
        loop {
            let stage = apply_step(&driver_store, step);
            if once && last_stage != Some(stage) {
                eprintln!("  [demo] {}", stage.label());
                last_stage = Some(stage);
            }
            step += 1;
            if once && step >= DEMO_STEPS {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(step_dur) => {}
                changed = driver_stop_rx.changed() => {
                    if changed.is_err() || *driver_stop_rx.borrow() {
                        break;
                    }
                }
            }
        }
    });

    if once {
        eprintln!(
            "suzu demo (isolated, no hardware, no settings modified) running one cycle at {app_url}"
        );
        let _ = driver_task.await;
        demo.stop().await;
        return Ok(());
    }

    if web {
        eprintln!("suzu demo listening on {app_url} (isolated — press Ctrl+C to stop)");
        eprintln!(
            "  Zero serial discovery · zero suzu.toml changes · synthetic storyboard looping"
        );
        if !no_open {
            match crate::open_in_browser(&app_url) {
                Ok(true) => {}
                Ok(false) => {
                    eprintln!("  (no graphical browser session detected; open {app_url} manually)");
                }
                Err(err) => {
                    eprintln!("  (could not auto-open browser: {err}; open {app_url} manually)");
                }
            }
        }
        let _ = tokio::signal::ctrl_c().await;
    } else {
        eprintln!("suzu demo web UI also live at {app_url} (isolated — press q / Esc to exit)");
        let _ = pulse::run(addr.to_string(), None).await;
    }

    let _ = driver_stop_tx.send(true);
    let _ = driver_task.await;
    demo.stop().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn demo_server_is_isolated_and_walks_all_storyboard_stages() {
        let demo = DemoServer::start().await.expect("demo server binds");
        // Ephemeral port must never collide with default production daemon port 7899.
        assert_ne!(demo.addr.port(), 7899);

        let mut seen = Vec::new();
        for step in 0..DEMO_STEPS {
            if step == 18 {
                // Simulate the 3s elapsed between step 15's warn overlay and step 18's recovery.
                demo.store
                    .sweep_at(std::time::Instant::now() + Duration::from_secs(4));
            }
            let stage = apply_step(&demo.store, step);
            if seen.last() != Some(&stage) {
                seen.push(stage);
            }
            if step == 5 {
                let view = demo.store.current().view_at(std::time::Instant::now());
                let act = view.activity.expect("waiting activity active");
                assert_eq!(act.id, "agent");
                assert_eq!(act.state, ActivityState::Waiting);
                assert_eq!(act.active_count, 2);
            }
            if step == 15 {
                let view = demo.store.current().view_at(std::time::Instant::now());
                assert_eq!(
                    view.metrics.get("sys.hot").map(String::as_str),
                    Some("cpu,disk")
                );
                let ov = view.overlay.expect("warn overlay active");
                assert_eq!(ov.level, EventLevel::Warn);
            }
            if step == 18 {
                let view = demo.store.current().view_at(std::time::Instant::now());
                assert!(!view.metrics.contains_key("sys.hot"));
                let ov = view.overlay.expect("recovery ok overlay active");
                assert_eq!(ov.level, EventLevel::Ok);
            }
            if step == 21 {
                let view = demo.store.current().view_at(std::time::Instant::now());
                assert!(view.quiet);
                assert!(!view.metrics.contains_key("sys.cpu"));
            }
        }

        assert!(seen.contains(&DemoStage::Monitoring));
        assert!(seen.contains(&DemoStage::ProgressRunning));
        assert!(seen.contains(&DemoStage::ProgressWaiting));
        assert!(seen.contains(&DemoStage::ProgressDone));
        assert!(seen.contains(&DemoStage::HotAndWarn));
        assert!(seen.contains(&DemoStage::Recovery));
        assert!(seen.contains(&DemoStage::Idle));

        // Verify /api/v1/state and /app/ respond on the isolated demo server.
        let mut stream = tokio::net::TcpStream::connect(demo.addr).await.unwrap();
        stream
            .write_all(
                b"GET /api/v1/state HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("demo-workstation"));

        let mut app_stream = tokio::net::TcpStream::connect(demo.addr).await.unwrap();
        app_stream
            .write_all(b"GET /app/ HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut app_resp = String::new();
        app_stream.read_to_string(&mut app_resp).await.unwrap();
        assert!(app_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(app_resp.contains("Suzu"));

        demo.stop().await;
    }
}
