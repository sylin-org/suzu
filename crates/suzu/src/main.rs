use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command as ProcessCommand, ExitCode};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use tokio::net::TcpListener;
use tokio::sync::watch;

use suzu::composer;
use suzu::config::{Config, DEFAULT_LISTEN};
use suzu::device::DeviceManager;
use suzu::device::manifest::BoardManifest;
use suzu::device::{pulse, serial, setup};
use suzu::ingest::http_api::{self, ApiState};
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
        /// Disable automatic firmware updates for confirmed serial devices
        #[arg(long)]
        no_auto_update: bool,
        /// Directory containing built firmware images (overrides embedded firmware)
        #[arg(long)]
        firmware_dir: Option<PathBuf>,
        /// Extra directory of drop-in device folders (`<id>/board.toml` + firmware) overlaid on built-ins
        #[arg(long)]
        devices_dir: Option<PathBuf>,
    },
    /// Open the full-screen responsive console display
    Pulse,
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
    },
    /// List live Suzu devices and detected candidate/busy ports
    List,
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
    /// Toggle night/quiet mode (on|off)
    Quiet { mode: String },
    /// Show current snapshot state
    State,
    /// Show the recent 50-event ring buffer
    Log,
    /// Wrap a command: emit start + ok/error overlay automatically
    Run {
        key: String,
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
    },
    /// Run stdio MCP server exposing `suzu_cmd`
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
            no_auto_update,
            firmware_dir,
            devices_dir,
        } => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(run_serve(
                config,
                no_ui,
                no_auto_update,
                firmware_dir,
                devices_dir,
            ))?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Pulse => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(pulse::run(cli.host))?;
            Ok(ExitCode::SUCCESS)
        }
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
        Cmd::Boards { devices_dir } => {
            let extra: Vec<PathBuf> = devices_dir.into_iter().collect();
            let manifest = BoardManifest::load_with_overlays(&extra);
            for b in manifest.boards() {
                let source = match b.source_dir.as_deref() {
                    Some(dir) => format!("overlay ({})", dir.display()),
                    None => "embedded".into(),
                };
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
        Cmd::List => {
            let body = http_request(&cli.host, "GET", "/api/v1/devices", None)?;
            let inv: suzu::device::DeviceInventory = serde_json::from_str(&body)?;
            if inv.devices.is_empty() && inv.ports.is_empty() {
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
        Cmd::Quiet { mode } => send_cmd_line(&cli.host, &format!("quiet {mode}")),
        Cmd::State => {
            let body = http_request(&cli.host, "GET", "/api/v1/state", None)?;
            let view: suzu::snapshot::SnapshotView = serde_json::from_str(&body)?;
            println!("host: {}", view.host_name);
            println!("quiet: {}", view.quiet);
            if let Some(ov) = view.overlay {
                println!("overlay: [{}] {} {}", ov.level.as_str(), ov.key, ov.text);
            }
            for (k, v) in view.metrics {
                println!("{k} = {v}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Log => {
            let body = http_request(&cli.host, "GET", "/api/v1/log", None)?;
            let entries: Vec<suzu::snapshot::LogEntry> = serde_json::from_str(&body)?;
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
            mcp::run_stdio(move |lines| {
                http_request(&host, "POST", "/api/v1/cmd", Some(lines)).map_err(|e| e.to_string())
            })?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Stdin => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf)?;
            let reply = http_request(&cli.host, "POST", "/api/v1/cmd", Some(&buf))?;
            print!("{reply}");
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn run_serve(
    config_path: Option<PathBuf>,
    no_ui: bool,
    no_auto_update: bool,
    firmware_dir: Option<PathBuf>,
    devices_dir: Option<PathBuf>,
) -> Result<()> {
    let (cfg, resolved_path) = Config::load(config_path.as_deref())?;
    let addr = cfg.listen_addr()?;

    // Single-instance guard: bind loopback HTTP before touching any serial port.
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind {addr} (is another suzu serve running?)"))?;

    let host_name = cfg.resolved_host_name();
    let ignored_ports = cfg.ignored_ports.clone();
    let auto_update = cfg.auto_update && !no_auto_update;
    let store = SnapshotStore::new(
        host_name.clone(),
        cfg.ttl_secs.clone(),
        cfg.overlay_duration(),
        &cfg.keys,
    );
    let mut overlay_dirs = Vec::new();
    if let Some(dir) = cfg.devices_dir.clone() {
        overlay_dirs.push(dir);
    }
    if let Some(dir) = devices_dir {
        overlay_dirs.push(dir);
    }
    let devices = DeviceManager::new(BoardManifest::load_with_overlays(&overlay_dirs));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // 1. Snapshot TTL & overlay sweeper (1 s)
    let sweep_store = store.clone();
    let mut sweep_shut = shutdown_rx.clone();
    let sweep_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = interval.tick() => { sweep_store.sweep(); }
                changed = sweep_shut.changed() => {
                    if changed.is_err() || *sweep_shut.borrow() { break; }
                }
            }
        }
    });

    // 2. Built-in OS telemetry sensor
    let sensor_task = tokio::spawn(sensor::system::run(
        store.clone(),
        sensor::system::DEFAULT_SAMPLE_INTERVAL,
        shutdown_rx.clone(),
    ));

    // 3. Composer dispatching snapshots to active devices
    let composer_task = tokio::spawn(composer::run(
        store.clone(),
        devices.clone(),
        shutdown_rx.clone(),
    ));

    // 4. USB serial discovery & session workers (strictly after TcpListener::bind)
    let discovery_task = tokio::spawn(serial::run_discovery(
        devices.clone(),
        ignored_ports,
        auto_update,
        firmware_dir.clone(),
        shutdown_rx.clone(),
    ));

    // 5. Ingest HTTP router: /api/v1/* + optional static /app/*
    let api_router = http_api::router(ApiState {
        store: store.clone(),
        devices: devices.clone(),
        config: Arc::new(Mutex::new((cfg, resolved_path))),
        firmware_dir,
        shutdown: shutdown_rx.clone(),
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
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            let _ = shutdown_tx.send(true);
            let _ = http_shut.changed().await;
        })
        .await?;

    let _ = tokio::join!(sweep_task, sensor_task, composer_task, discovery_task);
    Ok(())
}

fn run_wrapped(host: &str, key: &str, cmd: &[String]) -> Result<ExitCode> {
    let _ = http_request(
        host,
        "POST",
        "/api/v1/cmd",
        Some(&format!("info {key} running\n")),
    );
    let start = Instant::now();
    let status = ProcessCommand::new(&cmd[0])
        .args(&cmd[1..])
        .status()
        .with_context(|| format!("failed to launch '{}'", cmd[0]))?;
    let secs = start.elapsed().as_secs();
    if status.success() {
        let _ = http_request(
            host,
            "POST",
            "/api/v1/cmd",
            Some(&format!("ok {key} done ({secs}s)\n")),
        );
        Ok(ExitCode::SUCCESS)
    } else {
        let code = status.code().unwrap_or(1);
        let _ = http_request(
            host,
            "POST",
            "/api/v1/cmd",
            Some(&format!("error {key} exit {code} ({secs}s)\n")),
        );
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

fn send_cmd_line(host: &str, line: &str) -> Result<ExitCode> {
    let reply = http_request(host, "POST", "/api/v1/cmd", Some(&format!("{line}\n")))?;
    print!("{reply}");
    Ok(ExitCode::SUCCESS)
}

/// Instant synchronous loopback HTTP/1.1 client — zero Tokio overhead for CLI verbs.
fn http_request(host: &str, method: &str, path: &str, body: Option<&str>) -> Result<String> {
    let clean_host = host.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = TcpStream::connect(clean_host).with_context(|| {
        format!("could not connect to suzu at {clean_host} — is `suzu serve` running?")
    })?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;

    let payload = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {clean_host}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes())?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let Some((head, resp_body)) = text.split_once("\r\n\r\n") else {
        bail!("malformed HTTP response from {clean_host}");
    };
    let status_code: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(500);
    if status_code >= 400 {
        bail!("HTTP {status_code}: {}", resp_body.trim());
    }
    Ok(resp_body.to_string())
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
}
