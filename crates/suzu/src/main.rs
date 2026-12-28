use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Command as ProcessCommand, ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod doctor;
mod install;
#[cfg(windows)]
mod win_service;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use tokio::net::TcpListener;
use tokio::sync::watch;

use suzu::composer;
use suzu::config::{Config, DEFAULT_LISTEN};
use suzu::device::DeviceManager;
use suzu::device::manifest::BoardManifest;
use suzu::device::{pulse, serial, setup};
use suzu::ingest::http_api::{self, ApiState, SerialMode};
use suzu::ingest::{http_app, mcp};
use suzu::sensor;
use suzu::snapshot::SnapshotStore;

#[derive(Parser)]
#[command(name = "suzu", version, about = "Tiny presence display service")]
struct Cli {
    /// Loopback host:port of the running Suzu service
    #[arg(long, global = true, default_value = DEFAULT_LISTEN)]
    host: String,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the Suzu daemon on loopback (127.0.0.1:7899)
    Serve {
        /// Optional path to suzu.toml config file
        #[arg(long)]
        config: Option<PathBuf>,
        /// Disable the static web app at /app/* (API /api/v1/* stays enabled)
        #[arg(long)]
        no_ui: bool,
        /// Skip serial discovery and refuse firmware writes in this service
        #[arg(long)]
        no_serial: bool,
        /// Disable automatic firmware updates for confirmed serial devices
        #[arg(long)]
        no_auto_update: bool,
        /// Directory containing built firmware images (overrides embedded firmware)
        #[arg(long)]
        firmware_dir: Option<PathBuf>,
        /// Extra directory of drop-in device folders (`<id>/board.toml` + firmware) overlaid on built-ins
        #[arg(long)]
        devices_dir: Option<PathBuf>,
        /// Run under the Windows Service Control Manager (used by `suzu install --service`)
        #[arg(long)]
        service: bool,
    },
    /// Open the full-screen responsive console display (`suzu pulse`, `suzu pulse --demo`, or `suzu pulse <ssh-host>`)
    Pulse {
        /// Optional target: `this` (local machine), loopback `host:port`, or an SSH host (e.g. `stone-a`)
        #[arg(conflicts_with = "demo")]
        target: Option<String>,
        /// Run an offline walkthrough without a service, settings or USB access
        #[arg(long)]
        demo: bool,
    },
    /// Open the Suzu web UI (/app/) in the default browser when available
    Launch,
    /// Check daemon health, PATH, board overlays, and serial permissions
    Doctor {
        /// Extra directory of drop-in device folders to inspect
        #[arg(long)]
        devices_dir: Option<PathBuf>,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
        /// Require a reachable service as well as zero failed checks
        #[arg(long)]
        check: bool,
    },
    /// Check whether the local Suzu service is reachable and healthy
    Health {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Set up Suzu on this machine (OS permissions, PATH, and background service)
    Install {
        /// Apply the plan without interactive confirmation prompts
        #[arg(short = 'y', long)]
        yes: bool,
        /// Show what Suzu would configure on this OS without making changes
        #[arg(long)]
        dry_run: bool,
        /// Remove Suzu's installed service, udev rules, shortcuts, and binary
        #[arg(long)]
        uninstall: bool,
        /// Target user account for the Linux background service (defaults to SUDO_USER / current user)
        #[arg(long)]
        user: Option<String>,
        /// Linux only. Initialize a missing service config from this TOML file.
        #[arg(long,conflicts_with_all=["no_service","uninstall"])]
        import_config: Option<PathBuf>,
        /// Linux only. Confirm a first service start with defaults when the invoking user's XDG path is unavailable.
        #[arg(long, conflicts_with_all=["import_config","no_service","uninstall"])]
        use_default_config: bool,
        /// Skip installing or enabling the background service
        #[arg(long)]
        no_service: bool,
        /// Install the native Windows background service (`Suzu`) so Suzu starts at boot
        #[arg(long)]
        service: bool,
        /// Alias for `--service` on Windows (registers boot-time background service)
        #[arg(long)]
        auto_start: bool,
    },
    /// Probe silicon and flash Suzu firmware onto supported USB displays
    Setup {
        #[command(subcommand)]
        action: Option<SetupAction>,
        /// Automatically flash unambiguously matched candidate boards after silicon verification
        #[arg(long, global = true)]
        auto: bool,
        /// Fingerprint the silicon via ROM bootloader without flashing anything
        #[arg(long, global = true)]
        probe_only: bool,
        /// Target serial port (e.g. COM20 or /dev/ttyUSB0)
        #[arg(long, global = true)]
        port: Option<String>,
        /// Target board id from devices/*/board.toml (e.g. esp8266-oled, esp32-tdisplay)
        #[arg(long, global = true)]
        board: Option<String>,
        /// Directory containing built firmware images (overrides embedded/overlaid firmware)
        #[arg(long, global = true)]
        firmware_dir: Option<PathBuf>,
        /// Extra directory of drop-in device folders overlaid on built-ins
        #[arg(long, global = true)]
        devices_dir: Option<PathBuf>,
    },
    /// List all supported boards (built-in + locally overlaid from devices/)
    Boards {
        /// Extra directory of drop-in device folders to include
        #[arg(long)]
        devices_dir: Option<PathBuf>,
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Validate a board pack folder (or devices/ root) offline without hardware
    Validate {
        /// Path to a `<board-id>/` folder or a parent `devices/` directory
        #[arg(default_value = "devices")]
        path: PathBuf,
        /// Optional `firmware/` source root to check `hi` beacon version agreement
        #[arg(long)]
        firmware_src: Option<PathBuf>,
        /// Print an offline wire transcript using each board's capabilities
        #[arg(long)]
        simulate: bool,
    },
    /// List live Suzu devices and detected candidate/busy ports
    List {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Emit an info overlay event
    Info {
        key: String,
        #[arg(trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Emit an ok/completion overlay event
    Ok {
        key: String,
        #[arg(trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Emit a warning overlay event (e.g. `suzu warn cpu.load 96`)
    Warn {
        key: String,
        #[arg(trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Emit an error overlay event
    Error {
        key: String,
        #[arg(trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// Set a custom monitor metric key
    Set {
        key: String,
        #[arg(trailing_var_arg = true, required = true)]
        value: Vec<String>,
    },
    /// Delete a monitor metric key
    Del { key: String },
    /// Report work in progress (`suzu progress backup 42% Uploading`, `wait`, `done`, `fail`, `clear`)
    Progress {
        id: String,
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// Extend the lifetime of a live activity without changing its state
    Renew { id: String },
    /// Show, refresh, list, or clear curated status badges (`lock`, `alert`, `bell`, `sync`, `eye`, `bolt`, `heart`, `wrench`)
    Badge {
        /// Badge name (or `clear` to remove all; omit to list active badges)
        name: Option<String>,
        /// Optional action (`off`)
        action: Option<String>,
    },
    /// Toggle night/quiet mode (on|off)
    Quiet { mode: String },
    /// Show current snapshot state
    State {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Show the recent 50-event ring buffer
    Log {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Wrap a command: emit start + ok/error overlay automatically
    Run {
        key: String,
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
    },
    /// Run stdio MCP server exposing `suzu_cmd` and `suzu_state`
    Mcp,
    /// Read newline-delimited commands from stdin
    #[command(name = "-")]
    Stdin,
}

#[derive(Subcommand)]
enum SetupAction {
    /// Alias for `suzu setup --auto`
    Auto,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run_cli(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("suzu: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_cli(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Cmd::Serve {
            config,
            no_ui,
            no_serial,
            no_auto_update,
            firmware_dir,
            devices_dir,
            service,
        } => {
            let serial_mode = if no_serial {
                SerialMode::Disabled
            } else if no_auto_update {
                SerialMode::Manual
            } else {
                SerialMode::Automatic
            };
            if service {
                #[cfg(windows)]
                {
                    win_service::run_dispatcher(move |shutdown_rx, on_ready| {
                        let rt = tokio::runtime::Builder::new_multi_thread()
                            .enable_all()
                            .build()?;
                        rt.block_on(run_serve(
                            config,
                            no_ui,
                            serial_mode,
                            firmware_dir,
                            devices_dir,
                            Some(shutdown_rx),
                            Some(on_ready),
                        ))
                    })?;
                    return Ok(ExitCode::SUCCESS);
                }
                #[cfg(not(windows))]
                {
                    bail!(
                        "`suzu serve --service` is only for the Windows Service Control Manager \
                         (on Unix, systemd/OpenRC/runit/rc.d/launchd invoke `suzu serve` directly)"
                    );
                }
            }
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(run_serve(
                config,
                no_ui,
                serial_mode,
                firmware_dir,
                devices_dir,
                None,
                None,
            ))?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Pulse { demo: true, .. } => {
            pulse::run_demo()?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Pulse {
            target,
            demo: false,
        } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(pulse::run(cli.host, target))?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Launch => run_launch(&cli.host),
        Cmd::Doctor {
            devices_dir,
            json,
            check,
        } => doctor::run(
            &cli.host,
            doctor::DoctorOptions {
                devices_dir,
                json,
                check,
            },
            |h, path| http_request(h, "GET", path, None),
        ),
        Cmd::Health { json } => Ok(run_health(&cli.host, json)),
        Cmd::Install {
            yes,
            dry_run,
            uninstall,
            user,
            import_config,
            use_default_config,
            no_service,
            service,
            auto_start,
        } => install::run(install::InstallOptions {
            yes,
            dry_run,
            uninstall,
            user,
            import_config,
            use_default_config,
            no_service,
            service,
            auto_start,
        }),
        Cmd::Setup {
            action,
            auto,
            probe_only,
            port,
            board,
            firmware_dir,
            devices_dir,
        } => {
            let is_auto = auto || matches!(action, Some(SetupAction::Auto));
            setup::run(setup::SetupOptions {
                auto: is_auto,
                probe_only,
                port,
                board,
                firmware_dir,
                devices_dir,
                host: cli.host,
            })?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Boards { devices_dir, json } => {
            let extra: Vec<PathBuf> = devices_dir.into_iter().collect();
            let manifest = BoardManifest::load_with_overlays(&extra);
            let source = |b: &suzu::device::manifest::BoardSpec| match b.source_dir.as_deref() {
                Some(dir) => format!("overlay ({})", dir.display()),
                None => "embedded".into(),
            };
            if json {
                let boards: Vec<_> = manifest
                    .boards()
                    .iter()
                    .map(|b| {
                        serde_json::json!({
                            "id":b.id,"name":b.name,"firmware_version":b.firmware_version,
                            "flash_method":b.flash_method,"vid_pid":b.vid_pid,"faces":b.faces,
                            "source":source(b)
                        })
                    })
                    .collect();
                let overlay_dirs: Vec<_> = BoardManifest::default_overlay_dirs()
                    .into_iter()
                    .chain(extra)
                    .map(
                        |p| serde_json::json!({"path":p.display().to_string(),"exists":p.is_dir()}),
                    )
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"boards":boards,"overlay_dirs":overlay_dirs})
                    )?
                );
                return Ok(ExitCode::SUCCESS);
            }
            for b in manifest.boards() {
                let source = source(b);
                println!(
                    "{:<18} {:<8} {:<12} {:<20} {}",
                    b.id,
                    b.firmware_version,
                    b.flash_method,
                    b.vid_pid.join(","),
                    source
                );
            }
            println!();
            println!("Overlay directories:");
            for dir in BoardManifest::default_overlay_dirs() {
                let state = if dir.is_dir() {
                    "exists"
                } else {
                    "not created"
                };
                println!("  {} ({state})", dir.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Validate {
            path,
            firmware_src,
            simulate,
        } => {
            let reports = suzu::device::validate::validate_path(&path, firmware_src.as_deref());
            let mut failed = 0usize;
            for r in &reports {
                let id = r
                    .board_id
                    .as_deref()
                    .unwrap_or_else(|| r.board_dir.to_str().unwrap_or("unknown"));
                let simulations = if simulate && r.is_ok() {
                    r.spec
                        .iter()
                        .flat_map(|spec| {
                            [false, true]
                                .map(|modern| composer::simulate::simulate_profile(spec, modern))
                        })
                        .collect::<Vec<_>>()
                } else {
                    vec![]
                };
                if r.is_ok() && simulations.iter().all(|s| s.is_ok()) {
                    println!("[OK  ] {:<18} {}", id, r.checks.join(" · "));
                } else {
                    failed += 1;
                    println!("[FAIL] {:<18} ({})", id, r.board_dir.display());
                    for err in r
                        .errors
                        .iter()
                        .chain(simulations.iter().flat_map(|sim| &sim.errors))
                    {
                        println!("       - {err}");
                    }
                }
                for sim in simulations {
                    println!(
                        "--- simulated wire transcript for {id} (offline; does not verify physical wiring) ---"
                    );
                    println!(
                        "entries={}/{} updated_entries={} max_line={} longest_line_bytes={} dropped_oversubscribed_keys={}",
                        sim.entry_count,
                        sim.max_entries,
                        sim.updated_entry_count,
                        sim.max_line,
                        sim.longest_line_bytes,
                        sim.dropped_keys_count
                    );
                    for line in sim.lines {
                        print!("{line}");
                    }
                }
            }
            println!(
                "\nValidated {} board pack(s): {} passed, {} failed.",
                reports.len(),
                reports.len() - failed,
                failed
            );
            Ok(if failed == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Cmd::List { json } => {
            let body = http_request(&cli.host, "GET", "/api/v1/devices", None)?;
            let inv: suzu::device::DeviceInventory = serde_json::from_str(&body)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&inv)?);
                return Ok(ExitCode::SUCCESS);
            }
            for update in &inv.updates {
                println!("{}: {} {}", update.port, update.state, update.message);
            }
            if inv.devices.is_empty() && inv.ports.is_empty() && inv.updates.is_empty() {
                println!("No Suzu devices or candidate ports detected.");
                return Ok(ExitCode::SUCCESS);
            }
            for d in inv.devices {
                let upd = d
                    .update_available
                    .map(|v| format!(" (update available: {v})"))
                    .unwrap_or_default();
                println!(
                    "{:<18} {:<16} {:<7} {:<8} {}{}",
                    d.id,
                    d.board,
                    format!("{:?}", d.kind).to_ascii_lowercase(),
                    d.fw_version,
                    d.endpoint,
                    upd
                );
            }
            for p in inv.ports {
                println!(
                    "{:<18} {:<16} {:<7} {}",
                    p.port,
                    p.vid_pid.unwrap_or_else(|| "-".into()),
                    format!("{:?}", p.status).to_ascii_lowercase(),
                    p.detail.unwrap_or_default()
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Info { key, text } => send_cmd_line(&cli.host, &join_evt("info", &key, &text)),
        Cmd::Ok { key, text } => send_cmd_line(&cli.host, &join_evt("ok", &key, &text)),
        Cmd::Warn { key, text } => send_cmd_line(&cli.host, &join_evt("warn", &key, &text)),
        Cmd::Error { key, text } => send_cmd_line(&cli.host, &join_evt("error", &key, &text)),
        Cmd::Set { key, value } => {
            send_cmd_line(&cli.host, &format!("set {key} {}", value.join(" ")))
        }
        Cmd::Del { key } => send_cmd_line(&cli.host, &format!("del {key}")),
        Cmd::Renew { id } => send_cmd_line(&cli.host, &format!("renew {id}")),
        Cmd::Progress { id, args } => send_cmd_line(&cli.host, &join_evt("progress", &id, &args)),
        Cmd::Badge { name, action } => match name {
            None => {
                let body = http_request(&cli.host, "GET", "/api/v1/state", None)?;
                let view: suzu::snapshot::SnapshotView = serde_json::from_str(&body)?;
                if view.badges.is_empty() {
                    println!(
                        "No active badges. Available: {}",
                        suzu::snapshot::BADGE_NAMES.join(", ")
                    );
                } else {
                    for b in view.badges {
                        let secs = b.remaining_ms.div_ceil(1000);
                        let rem = if secs >= 60 {
                            format!("{}m{:02}s", secs / 60, secs % 60)
                        } else {
                            format!("{secs}s")
                        };
                        println!("{:<10} expires in {rem}", b.name);
                    }
                }
                Ok(ExitCode::SUCCESS)
            }
            Some(n) if n.eq_ignore_ascii_case("clear") => {
                if action.is_some() {
                    bail!("usage: suzu badge clear");
                }
                send_cmd_line(&cli.host, "badge clear")
            }
            Some(n) => match action.as_deref() {
                Some(a) if a.eq_ignore_ascii_case("off") => {
                    send_cmd_line(&cli.host, &format!("badge {n} off"))
                }
                Some(other) => bail!("unknown badge action '{other}' (expected `off`)"),
                None => send_cmd_line(&cli.host, &format!("badge {n}")),
            },
        },
        Cmd::Quiet { mode } => send_cmd_line(&cli.host, &format!("quiet {mode}")),
        Cmd::State { json } => {
            let body = http_request(&cli.host, "GET", "/api/v1/state", None)?;
            let view: suzu::snapshot::SnapshotView = serde_json::from_str(&body)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
                return Ok(ExitCode::SUCCESS);
            }
            println!("host: {}", view.host_name);
            println!("quiet: {}", view.quiet);
            if let Some(ov) = view.overlay {
                println!("overlay: [{}] {} {}", ov.level.as_str(), ov.key, ov.text);
            }
            if let Some(act) = view.activity {
                let pct = act.pct.map(|p| format!(" {p}%")).unwrap_or_default();
                let extra = if act.active_count > 1 {
                    format!(" (+{} more)", act.active_count - 1)
                } else {
                    String::new()
                };
                println!(
                    "activity: [{}] {} {}{}{}",
                    act.state.as_str(),
                    act.id,
                    act.label,
                    pct,
                    extra
                );
            }
            if !view.badges.is_empty() {
                let list: Vec<String> = view
                    .badges
                    .iter()
                    .map(|b| format!("{} ({}s)", b.name, b.remaining_ms.div_ceil(1000)))
                    .collect();
                println!("badges: {}", list.join(", "));
            }
            for (k, v) in view.metrics {
                println!("{k} = {v}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Log { json } => {
            let body = http_request(&cli.host, "GET", "/api/v1/log", None)?;
            let entries: Vec<suzu::snapshot::LogEntry> = serde_json::from_str(&body)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
                return Ok(ExitCode::SUCCESS);
            }
            if entries.is_empty() {
                println!("No recent events.");
            } else {
                for e in entries {
                    println!(
                        "#{} {:<5} {} {}",
                        e.seq,
                        e.level.as_str().to_ascii_uppercase(),
                        e.key,
                        e.text
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Run { key, cmd } => run_wrapped(&cli.host, &key, &cmd),
        Cmd::Mcp => {
            let host = cli.host.clone();
            mcp::run_stdio(move |call| {
                match call {
                    mcp::ToolCall::Command(lines) => {
                        http_request(&host, "POST", "/api/v1/cmd", Some(lines))
                    }
                    mcp::ToolCall::State => http_request(&host, "GET", "/api/v1/state", None),
                }
                .map_err(|e| e.to_string())
            })?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Stdin => {
            let mut buf = String::new();
            io::stdin()
                .take(2 * 1024 * 1024 + 1)
                .read_to_string(&mut buf)?;
            anyhow::ensure!(buf.len() <= 2 * 1024 * 1024, "command batch too large");
            let reply = http_request(&cli.host, "POST", "/api/v1/cmd", Some(&buf))?;
            print!("{reply}");
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn run_serve(
    config_path: Option<PathBuf>,
    no_ui: bool,
    serial_mode: SerialMode,
    firmware_dir: Option<PathBuf>,
    devices_dir: Option<PathBuf>,
    external_shutdown: Option<watch::Receiver<bool>>,
    on_ready: Option<Box<dyn FnOnce() + Send>>,
) -> Result<()> {
    let (cfg, resolved_path) = Config::load(config_path.as_deref())?;
    let addr = cfg.listen_addr()?;

    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;

    // Single-instance guard: bind loopback HTTP before touching any serial port.
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind {addr} (is another suzu serve running?)"))?;
    let host_name = cfg.resolved_host_name();
    let ignored_ports = cfg.ignored_ports.clone();
    let serial_mode = match serial_mode {
        SerialMode::Automatic if !cfg.auto_update => SerialMode::Manual,
        mode => mode,
    };
    let store = SnapshotStore::try_new(
        host_name.clone(),
        cfg.ttl_secs.clone(),
        cfg.overlay_duration(),
        &cfg.keys,
    )
    .map_err(anyhow::Error::msg)?;
    let mut overlay_dirs = Vec::new();
    if let Some(dir) = cfg.devices_dir.clone() {
        overlay_dirs.push(dir);
    }
    if let Some(dir) = devices_dir {
        overlay_dirs.push(dir);
    }
    let devices = DeviceManager::new(BoardManifest::load_with_overlays(&overlay_dirs));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let mut workers = tokio::task::JoinSet::new();
    // 1. Snapshot TTL & overlay sweeper (1 s)
    let sweep_store = store.clone();
    let mut sweep_shut = shutdown_rx.clone();
    let sweep_devices = devices.clone();
    workers.spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = interval.tick() => { sweep_store.sweep(); sweep_devices.expire_confirmations(Instant::now()); }
                changed = sweep_shut.changed() => {
                    if changed.is_err() || *sweep_shut.borrow() { break; }
                }
            }
        }
    });

    // 2. Built-in OS telemetry sensor + zero-config threshold nudges
    workers.spawn(sensor::system::run(
        store.clone(),
        cfg.sample_interval(),
        cfg.disk_target(),
        cfg.alerts.clone(),
        shutdown_rx.clone(),
    ));

    // 3. Composer dispatching snapshots to active devices
    workers.spawn(composer::run(
        store.clone(),
        devices.clone(),
        shutdown_rx.clone(),
    ));

    // 4. USB serial discovery & session workers (strictly after TcpListener::bind)
    if serial_mode != SerialMode::Disabled {
        workers.spawn(serial::run_discovery(
            devices.clone(),
            ignored_ports,
            serial_mode == SerialMode::Automatic,
            firmware_dir.clone(),
            shutdown_rx.clone(),
        ));
    }

    let shared_config = Arc::new(Mutex::new((cfg, resolved_path)));

    // 4b. Persist device-initiated button choices (rotation/face) into snapshot & suzu.toml
    {
        let store = store.clone();
        let config = shared_config.clone();
        let devices = devices.clone();
        let mut cfg_shut = shutdown_rx.clone();
        workers.spawn(async move {
            loop {
                let ev = tokio::select! {
                    biased;
                    _ = cfg_shut.changed() => break,
                    ev = devices.next_device_config() => ev,
                };
                let config = config.clone();
                let store = store.clone();
                let devices = devices.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let scoped_key = format!("@{}/{}", ev.chip_id, ev.key);
                    let mut guard = config.lock().expect("config writer");
                    if !devices.is_current(&ev.chip_id, ev.generation) {
                        eprintln!("suzu: discarded stale button setting {scoped_key}");
                        return;
                    }
                    let (cfg, path) = &mut *guard;
                    match cfg.commit(&store, path.as_deref(), &[(&scoped_key, Some(&ev.value))]) {
                        Ok(suzu::config::SaveOutcome::Saved) => {}
                        Ok(suzu::config::SaveOutcome::MemoryOnly) => {
                            eprintln!("suzu: {scoped_key} in RAM only, no config path")
                        }
                        Ok(suzu::config::SaveOutcome::Failed(e)) => {
                            eprintln!("suzu: {scoped_key} applied in RAM only: {e:#}")
                        }
                        Err(e) => eprintln!("suzu: invalid button setting {scoped_key}: {e}"),
                    }
                })
                .await;
                if let Err(error) = result {
                    eprintln!("suzu: config writer failed: {error}");
                    break;
                }
            }
        });
    }

    // 5. Ingest HTTP router: /api/v1/* + optional static /app/*
    let api_router = http_api::router(ApiState {
        store: store.clone(),
        devices: devices.clone(),
        config: shared_config,
        serial_mode,
        firmware_dir,
        shutdown: shutdown_rx.clone(),
        started_at_unix_ms: http_api::unix_now_ms(),
    });
    let app = if no_ui {
        api_router.merge(http_app::favicon_only())
    } else {
        api_router
            .merge(http_app::router())
            .merge(http_app::favicon_only())
    };

    eprintln!(
        "suzu serve listening on http://{addr} (host: {host_name}{})",
        if no_ui { ", api-only" } else { ", ui: /app/" }
    );

    let mut http_shut = shutdown_rx.clone();
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        let _ = http_shut.wait_for(|v| *v).await;
    });
    let server = std::future::IntoFuture::into_future(server);
    tokio::pin!(server);
    if let Some(notify_ready) = on_ready {
        notify_ready();
    }

    let mut result = Ok(());
    let mut server_done = false;
    tokio::select! {
        done=&mut server=>{server_done=true;result=done.map_err(anyhow::Error::from);}
        worker=workers.join_next()=>{result=Err(anyhow::anyhow!("background worker exited unexpectedly: {worker:?}"));}
        _ = tokio::signal::ctrl_c() => {}
            _ = async {
                #[cfg(unix)]
                terminate.recv().await;
                #[cfg(not(unix))]
                std::future::pending::<()>().await;
            } => {}
            _ = async {
                if let Some(mut ext) = external_shutdown {
                    let _ = ext.wait_for(|stop| *stop).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
    }
    devices.stop_admitting_updates();
    let _ = shutdown_tx.send(true);
    if !server_done && let Ok(Err(err)) = tokio::time::timeout(Duration::from_secs(2), server).await
    {
        result = Err(err.into());
    }
    devices.drain_updates().await;
    while let Some(joined) = workers.join_next().await {
        if let Err(err) = joined {
            eprintln!("suzu: worker failure during shutdown: {err}");
            result = Err(err.into());
        }
    }
    while let Some(lost) = devices.pop_device_config() {
        eprintln!(
            "suzu: shutdown before saving {} for {}",
            lost.key, lost.chip_id
        );
    }
    result
}

fn app_url_for_host(host: &str) -> Result<String> {
    let trimmed = host.trim();
    let clean = trimmed
        .strip_prefix("http://")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if clean.is_empty() || clean.contains("://") || clean.chars().any(char::is_whitespace) {
        bail!("invalid suzu host '{host}'");
    }
    Ok(format!("http://{clean}/app/"))
}

fn run_launch(host: &str) -> Result<ExitCode> {
    let url = app_url_for_host(host)?;

    // Verify `suzu serve` is reachable and serving `/app/` before opening a browser tab.
    match http_request(host, "GET", "/app/", None) {
        Ok(_) => {}
        Err(err) if err.to_string().starts_with("HTTP 404") => {
            bail!("web UI is not available at {url} (was `suzu serve` started with --no-ui?)");
        }
        Err(err) => return Err(err),
    }

    match open_in_browser(&url)? {
        true => println!("Opened {url}"),
        false => {
            println!(
                "No graphical browser available in this session; open {url} or run `suzu pulse`."
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Launch `url` in the OS default browser when a desktop session is available.
/// Returns `Ok(true)` if launched, or `Ok(false)` when no graphical session/opener is available.
fn open_in_browser(url: &str) -> Result<bool> {
    #[cfg(target_os = "windows")]
    {
        ProcessCommand::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to open default browser for {url}"))?;
        Ok(true)
    }

    #[cfg(target_os = "macos")]
    {
        ProcessCommand::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to open default browser for {url}"))?;
        Ok(true)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display {
            return Ok(false);
        }
        match ProcessCommand::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(_) => Ok(true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err).with_context(|| format!("failed to launch xdg-open for {url}")),
        }
    }

    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let _ = url;
        Ok(false)
    }
}

fn format_run_label(cmd: &[String]) -> String {
    let joined = cmd.join(" ").replace(['\r', '\n'], " ");
    let trimmed = joined.trim();
    if trimmed.len() <= 48 {
        return trimmed.to_string();
    }
    let mut end = 48;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

fn run_wrapped(host: &str, key: &str, cmd: &[String]) -> Result<ExitCode> {
    let label = format_run_label(cmd);
    let owner = format!(
        "{:x}-{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let valid = suzu::snapshot::validate_key(key).is_ok() && !key.starts_with('@');
    let report = {
        let host = host.to_string();
        let id = key.to_string();
        move |action: &str, text: &str| -> Option<Duration> {
            if !valid {
                return None;
            }
            let body =
                serde_json::json!({"id":id,"owner":owner,"action":action,"text":text}).to_string();
            let timeout = Duration::from_millis(300);
            match suzu::http_client::request(
                &host,
                "POST",
                "/api/v1/run",
                &body,
                "application/json",
                timeout,
                timeout,
            ) {
                Ok((409, _)) => None,
                Ok((200, body)) => Some(Duration::from_millis(
                    body.trim()
                        .parse::<u64>()
                        .unwrap_or(10000)
                        .clamp(250, 10000),
                )),
                _ => Some(Duration::from_secs(2)),
            }
        }
    };
    let (stop_tx, rx) = std::sync::mpsc::channel::<()>();
    let initial = report("running", &label);
    let heartbeat = initial.and_then(|mut interval| {
        let beat = report.clone();
        std::thread::Builder::new()
            .name("suzu-run".into())
            .spawn(move || {
                while matches!(
                    rx.recv_timeout(interval),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    let Some(next) = beat("running", &label) else {
                        return false;
                    };
                    interval = next;
                }
                true
            })
            .ok()
    });

    let start = Instant::now();
    let status_res = ProcessCommand::new(&cmd[0]).args(&cmd[1..]).status();
    drop(stop_tx);
    // Once the daemon acknowledges a cancellation, keep it local even if
    // the child outlives the daemon's bounded cancellation history.
    let report_exit = heartbeat.map_or(initial.is_some(), |handle| handle.join().unwrap_or(true));
    let finish = |action: &str, text: &str| {
        if report_exit {
            let _ = report(action, text);
        }
    };

    let status = match status_res {
        Ok(s) => s,
        Err(err) => {
            finish("clear", "");
            return Err(err).with_context(|| format!("failed to launch '{}'", cmd[0]));
        }
    };

    let secs = start.elapsed().as_secs();
    if status.success() {
        finish("done", &format!("({secs}s)"));
        Ok(ExitCode::SUCCESS)
    } else {
        #[cfg(unix)]
        let code = {
            use std::os::unix::process::ExitStatusExt;
            status
                .code()
                .or_else(|| status.signal().map(|sig| 128 + sig))
                .unwrap_or(1)
        };
        #[cfg(not(unix))]
        let code = status.code().unwrap_or(1);
        finish("fail", &format!("exit {code} ({secs}s)"));
        Ok(ExitCode::from(code.clamp(1, 255) as u8))
    }
}

fn join_evt(level: &str, key: &str, text: &[String]) -> String {
    if text.is_empty() {
        format!("{level} {key}")
    } else {
        format!("{level} {key} {}", text.join(" "))
    }
}

struct SingleLine<'a>(&'a str);
impl<'a> SingleLine<'a> {
    fn checked(line: &'a str) -> Result<Self> {
        anyhow::ensure!(
            !line.contains(['\r', '\n']),
            "single command contains a line break"
        );
        Ok(Self(line))
    }
}
fn send_cmd_line(host: &str, line: &str) -> Result<ExitCode> {
    let SingleLine(line) = SingleLine::checked(line)?;
    let reply = http_request(host, "POST", "/api/v1/cmd", Some(&format!("{line}\n")))?;
    print!("{reply}");
    Ok(ExitCode::SUCCESS)
}

#[derive(serde::Deserialize)]
struct HealthInfo {
    version: String,
    host_name: String,
    // Older services did not expose both effective flags.
    serial_enabled: Option<bool>,
    auto_update: Option<bool>,
}

fn probe_health(host: &str) -> Result<HealthInfo> {
    let body =
        http_request_with_timeout(host, "GET", "/api/v1/info", None, Duration::from_secs(2))?;
    serde_json::from_str(&body).context("invalid service info")
}

fn health_output(host: &str, json: bool, result: Result<HealthInfo>) -> (ExitCode, String) {
    let client = env!("CARGO_PKG_VERSION");
    match result {
        Ok(info) => {
            let matched = info.version == client;
            let message = if json {
                let payload = serde_json::json!({
                    "healthy": true,
                    "host": host,
                    "service_version": info.version,
                    "client_version": client,
                    "version_match": matched,
                    "host_name": info.host_name,
                    "serial_enabled": info.serial_enabled,
                    "auto_update": info.auto_update,
                });
                serde_json::to_string_pretty(&payload).expect("serialize health JSON")
            } else {
                let serial = match info.serial_enabled {
                    Some(true) => "on",
                    Some(false) => "off",
                    None => "unknown",
                };
                let suffix = if matched {
                    String::new()
                } else {
                    format!(" (cli={client})")
                };
                format!(
                    "ok host={} version={} serial={serial}{suffix}",
                    info.host_name, info.version
                )
                .replace(['\n', '\r'], " ")
            };
            (ExitCode::SUCCESS, message)
        }
        Err(error) => {
            let reason = error.to_string().replace(['\r', '\n'], " ");
            let message = if json {
                let payload = serde_json::json!({
                    "healthy": false,
                    "host": host,
                    "client_version": client,
                    "error": reason,
                });
                serde_json::to_string_pretty(&payload).expect("serialize health JSON")
            } else {
                format!("unhealthy ({host}): {reason}")
            };
            (ExitCode::FAILURE, message)
        }
    }
}

fn run_health(host: &str, json: bool) -> ExitCode {
    let (code, message) = health_output(host, json, probe_health(host));
    if json || code == ExitCode::SUCCESS {
        println!("{message}");
    } else {
        eprintln!("{message}");
    }
    code
}

/// Instant synchronous loopback HTTP/1.1 client — zero Tokio overhead for CLI verbs.
fn http_request(host: &str, method: &str, path: &str, body: Option<&str>) -> Result<String> {
    http_request_with_timeout(host, method, path, body, Duration::from_secs(5))
}

fn http_request_with_timeout(
    host: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Result<String> {
    let (status_code, resp_body) = suzu::http_client::request(
        host,
        method,
        path,
        body.unwrap_or(""),
        "text/plain; charset=utf-8",
        timeout,
        timeout,
    )?;
    if !(200..300).contains(&status_code) {
        bail!("HTTP {status_code}: {}", resp_body.trim());
    }
    Ok(resp_body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_setup_cli_flags_and_auto_subcommand() {
        let cli = Cli::try_parse_from(["suzu", "setup"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Setup {
                action: None,
                auto: false,
                probe_only: false,
                port: None,
                board: None,
                firmware_dir: None,
                devices_dir: None,
            }
        ));

        let cli = Cli::try_parse_from(["suzu", "boards", "--devices-dir", "my-devices"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Boards {
                json: false,
                devices_dir: Some(_),
            }
        ));

        let cli = Cli::try_parse_from(["suzu", "setup", "auto", "--firmware-dir", "fw"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Setup {
                action: Some(SetupAction::Auto),
                firmware_dir: Some(_),
                ..
            }
        ));

        let cli = Cli::try_parse_from([
            "suzu",
            "setup",
            "--auto",
            "--probe-only",
            "--port",
            "COM20",
            "--board",
            "esp8266-oled",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Setup {
                auto: true,
                probe_only: true,
                port: Some(_),
                board: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn parses_serve_auto_update_and_firmware_dir_flags() {
        let cli = Cli::try_parse_from(["suzu", "serve"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Serve {
                no_serial: false,
                no_auto_update: false,
                firmware_dir: None,
                ..
            }
        ));

        let cli = Cli::try_parse_from([
            "suzu",
            "serve",
            "--no-auto-update",
            "--firmware-dir",
            "custom-fw",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Serve {
                no_auto_update: true,
                firmware_dir: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn software_only_mode_can_also_disable_the_ui() {
        let cli = Cli::try_parse_from(["suzu", "serve", "--no-serial", "--no-ui"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Serve {
                no_serial: true,
                no_ui: true,
                ..
            }
        ));
    }

    #[test]
    fn parses_pulse_target_variants() {
        let cli = Cli::try_parse_from(["suzu", "pulse"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Pulse {
                target: None,
                demo: false
            }
        ));

        let cli = Cli::try_parse_from(["suzu", "pulse", "this"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Pulse { target: Some(ref t),demo:false } if t == "this"
        ));

        let cli = Cli::try_parse_from(["suzu", "pulse", "stone-a"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Pulse { target: Some(ref t),demo:false } if t == "stone-a"
        ));
    }

    #[test]
    fn pulse_demo_is_offline_only() {
        assert!(matches!(
            Cli::try_parse_from(["suzu", "pulse", "--demo"])
                .unwrap()
                .command,
            Cmd::Pulse {
                target: None,
                demo: true
            }
        ));
        for args in [["--demo", "stone-a"], ["this", "--demo"]] {
            assert!(Cli::try_parse_from(["suzu", "pulse", args[0], args[1]]).is_err());
        }
    }

    #[test]
    fn parses_validate_simulation() {
        let cli = Cli::try_parse_from(["suzu", "validate", "devices", "--simulate"]).unwrap();
        assert!(
            matches!(cli.command,Cmd::Validate{path,firmware_src:None,simulate:true} if path==std::path::Path::new("devices"))
        );
    }

    #[test]
    fn parses_inspection_options() {
        let parse = |s: &str| Cli::try_parse_from(s.split_whitespace()).unwrap().command;
        assert!(matches!(
            parse("suzu state --json"),
            Cmd::State { json: true }
        ));
        assert!(matches!(
            parse("suzu list --json"),
            Cmd::List { json: true }
        ));
        assert!(matches!(parse("suzu log --json"), Cmd::Log { json: true }));
        assert!(matches!(
            parse("suzu boards --json"),
            Cmd::Boards { json: true, .. }
        ));
        assert!(matches!(
            parse("suzu doctor --json --check"),
            Cmd::Doctor {
                json: true,
                check: true,
                ..
            }
        ));
        assert!(matches!(parse("suzu health"), Cmd::Health { json: false }));
        assert!(matches!(
            parse("suzu health --json"),
            Cmd::Health { json: true }
        ));
    }

    #[tokio::test]
    async fn health_uses_loopback_info_and_reports_a_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let (_stop, shutdown) = watch::channel(false);
        let app = http_api::router(ApiState {
            store: SnapshotStore::new(
                "probe-test".into(),
                Default::default(),
                Duration::from_secs(5),
                &Default::default(),
            ),
            devices: DeviceManager::new(BoardManifest::embedded()),
            config: Arc::new(Mutex::new((Config::default(), None))),
            serial_mode: SerialMode::Disabled,
            firmware_dir: None,
            shutdown,
            started_at_unix_ms: 0,
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let probe = || {
            let addr = host.clone();
            tokio::task::spawn_blocking(move || health_output(&addr, true, probe_health(&addr)))
        };
        let (code, line) = probe().await.unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        let status: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(status["healthy"], true);
        assert_eq!(status["host_name"], "probe-test");
        assert_eq!(status["version_match"], true);
        assert_eq!(status["serial_enabled"], false);
        assert_eq!(status["auto_update"], false);
        server.abort();
        let _ = server.await;
        let (code, line) = probe().await.unwrap();
        assert_eq!(code, ExitCode::FAILURE);
        let status: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(status["healthy"], false);
        assert!(status["error"].is_string());
    }

    #[test]
    fn parses_doctor_cli_flags() {
        let cli = Cli::try_parse_from(["suzu", "doctor"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Doctor {
                devices_dir: None,
                json: false,
                check: false
            }
        ));

        let cli = Cli::try_parse_from(["suzu", "doctor", "--devices-dir", "extra"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Doctor {
                json: false,
                check: false,
                devices_dir: Some(_)
            }
        ));
    }

    #[test]
    fn parses_install_cli_flags() {
        let cli = Cli::try_parse_from(["suzu", "install"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Install {
                yes: false,
                dry_run: false,
                uninstall: false,
                user: None,
                import_config: None,
                use_default_config: false,
                no_service: false,
                service: false,
                auto_start: false,
            }
        ));

        let cli = Cli::try_parse_from([
            "suzu",
            "install",
            "--yes",
            "--dry-run",
            "--user",
            "leo",
            "--no-service",
            "--service",
            "--auto-start",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Install {
                yes: true,
                dry_run: true,
                uninstall: false,
                user: Some(ref u),
                import_config:None,
                use_default_config:false,
                no_service: true,
                service: true,
                auto_start: true,
            } if u == "leo"
        ));

        let cli = Cli::try_parse_from(["suzu", "serve", "--service"]).unwrap();
        assert!(matches!(cli.command, Cmd::Serve { service: true, .. }));

        let cli = Cli::try_parse_from(["suzu", "install", "--uninstall", "-y"]).unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Install {
                yes: true,
                uninstall: true,
                ..
            }
        ));
    }

    #[test]
    fn badge_cli_uses_the_shared_expiry() {
        assert!(Cli::try_parse_from(["suzu", "badge"]).is_ok());
        assert!(Cli::try_parse_from(["suzu", "badge", "lock"]).is_ok());
        assert!(Cli::try_parse_from(["suzu", "badge", "lock", "off"]).is_ok());
        assert!(Cli::try_parse_from(["suzu", "badge", "clear"]).is_ok());
        assert!(Cli::try_parse_from(["suzu", "badge", "lock", "--ttl", "60"]).is_err());
    }

    #[tokio::test]
    async fn cleared_wrapper_skips_exit_report_and_preserves_exit_code() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let app = axum::Router::new().route(
            "/api/v1/run",
            axum::routing::post(move |body: String| async move {
                tx.send(body).unwrap();
                axum::http::StatusCode::CONFLICT
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        #[cfg(windows)]
        let cmd = ["cmd.exe".into(), "/C".into(), "exit 7".into()];
        #[cfg(not(windows))]
        let cmd = ["sh".into(), "-c".into(), "exit 7".into()];
        let code = tokio::task::spawn_blocking(move || run_wrapped(&host, "test", &cmd))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(code, ExitCode::from(7));
        assert!(rx.try_recv().unwrap().contains("running"));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[test]
    fn parses_progress_cli_and_runs_transparently_when_daemon_offline() {
        let cli = Cli::try_parse_from(["suzu", "progress", "backup", "42%", "Uploading", "data"])
            .unwrap();
        assert!(matches!(
            cli.command,
            Cmd::Progress { ref id, ref args } if id == "backup" && args == &["42%", "Uploading", "data"]
        ));

        // Reserve and immediately release a loopback port so nothing is listening.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let unused_port = listener.local_addr().unwrap().port();
        drop(listener);
        let dead_host = format!("127.0.0.1:{unused_port}");

        #[cfg(windows)]
        let ok_cmd = vec!["cmd.exe".into(), "/C".into(), "exit 0".into()];
        #[cfg(not(windows))]
        let ok_cmd = vec!["sh".into(), "-c".into(), "exit 0".into()];
        assert_eq!(
            run_wrapped(&dead_host, "test", &ok_cmd).unwrap(),
            ExitCode::SUCCESS
        );

        #[cfg(windows)]
        let fail_cmd = vec!["cmd.exe".into(), "/C".into(), "exit 7".into()];
        #[cfg(not(windows))]
        let fail_cmd = vec!["sh".into(), "-c".into(), "exit 7".into()];
        assert_eq!(
            run_wrapped(&dead_host, "test", &fail_cmd).unwrap(),
            ExitCode::from(7)
        );
    }

    #[test]
    fn parses_launch_and_formats_app_url() {
        let cli = Cli::try_parse_from(["suzu", "launch"]).unwrap();
        assert!(matches!(cli.command, Cmd::Launch));
        assert_eq!(cli.host, DEFAULT_LISTEN);

        let cli = Cli::try_parse_from(["suzu", "--host", "127.0.0.1:8080", "launch"]).unwrap();
        assert!(matches!(cli.command, Cmd::Launch));
        assert_eq!(
            app_url_for_host(&cli.host).unwrap(),
            "http://127.0.0.1:8080/app/"
        );
        assert_eq!(
            app_url_for_host("http://127.0.0.1:7899/").unwrap(),
            "http://127.0.0.1:7899/app/"
        );
        assert!(app_url_for_host("").is_err());
        assert!(app_url_for_host("127.0.0.1:7899 /bad").is_err());
        assert!(app_url_for_host("file:///etc/passwd").is_err());
    }
    #[test]
    fn single_verb_framing() {
        for bad in ["set a one\nset b two", "info a\rb", "del key\r\nquiet on"] {
            assert!(SingleLine::checked(bad).is_err());
        }
        assert!(SingleLine::checked("set key café").is_ok());
    }

    #[tokio::test]
    async fn serial_disabled_service_drains_on_external_stop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.toml");
        std::fs::write(&path, "listen = '127.0.0.1:0'\n").unwrap();
        let (stop, signal) = watch::channel(false);
        let (ready, notified) = tokio::sync::oneshot::channel();
        let service = run_serve(
            Some(path),
            true,
            SerialMode::Disabled,
            None,
            None,
            Some(signal),
            Some(Box::new(move || {
                ready.send(()).unwrap();
            })),
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            let (result, ()) = tokio::join!(service, async {
                notified.await.unwrap();
                stop.send(true).unwrap();
            });
            result.unwrap();
        })
        .await
        .expect("server and workers should drain on shutdown");
    }
}
