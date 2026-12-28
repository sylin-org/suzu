//! `suzu pulse` — full-screen responsive console presence device.
//!
//! Outside the self-contained demo, connects strictly to `/api/v1/events?client=pulse` over loopback HTTP/SSE
//! and maintains its own tiny 60-sample in-memory ring buffer for sparklines.
//! Keeps `device` decoupled from `snapshot` and `ingest`.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command as ProcessCommand};

use anyhow::{Context, Result, bail};
use crossterm::event::{self, Event as KeyEvent, KeyCode, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, Paragraph, Sparkline, Wrap};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const HISTORY_CAP: usize = 60;

#[derive(Debug, Clone, Deserialize)]
struct PulseOverlay {
    level: String,
    key: String,
    text: String,
    #[serde(default)]
    remaining_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct PulseActivity {
    id: String,
    state: String,
    label: String,
    #[serde(default)]
    pct: Option<u8>,
    #[serde(default)]
    remaining_ms: u64,
    #[serde(default)]
    active_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
struct PulseBadge {
    name: String,
    #[serde(default)]
    remaining_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct PulseState {
    host_name: String,
    #[serde(default)]
    quiet: bool,
    #[serde(default)]
    metrics: BTreeMap<String, String>,
    overlay: Option<PulseOverlay>,
    #[serde(default)]
    activity: Option<PulseActivity>,
    #[serde(default)]
    badges: Vec<PulseBadge>,
}

#[derive(Debug, Clone, Deserialize)]
struct PulseLogEntry {
    level: String,
    key: String,
    text: String,
}

#[derive(Debug, Clone, Deserialize)]
struct PulseDevice {
    #[allow(dead_code)]
    id: String,
    #[allow(dead_code)]
    board: String,
}

#[derive(Debug, Clone, Deserialize)]
struct PulseInventory {
    #[serde(default)]
    devices: Vec<PulseDevice>,
}

enum SseMsg {
    State(Box<PulseState>),
    Log(Vec<PulseLogEntry>),
    Devices(PulseInventory),
    Bye,
    Disconnected,
}

struct PulseModel {
    connected: bool,
    host_name: Option<String>,
    source_label: Option<String>,
    quiet: bool,
    metrics: BTreeMap<String, String>,
    history: BTreeMap<String, VecDeque<u64>>,
    overlay: Option<(PulseOverlay, Instant)>,
    activity: Option<(PulseActivity, Instant)>,
    badges: Vec<(String, Instant)>,
    log: Vec<PulseLogEntry>,
    devices: Vec<PulseDevice>,
    started: Instant,
}

impl PulseModel {
    fn new(source_label: Option<String>) -> Self {
        Self {
            connected: false,
            host_name: None,
            source_label,
            quiet: false,
            metrics: BTreeMap::new(),
            history: BTreeMap::new(),
            overlay: None,
            activity: None,
            badges: Vec::new(),
            log: Vec::new(),
            devices: Vec::new(),
            started: Instant::now(),
        }
    }

    fn apply(&mut self, msg: SseMsg) {
        match msg {
            SseMsg::State(s) => {
                let s = *s;
                self.connected = true;
                if !s.host_name.is_empty() {
                    self.host_name = Some(s.host_name);
                }
                self.quiet = s.quiet;
                for key in ["sys.cpu", "sys.mem", "sys.disk", "sys.gpu"] {
                    if let Some(val) = s.metrics.get(key)
                        && let Ok(n) = val.trim().parse::<u64>()
                    {
                        let ring = self
                            .history
                            .entry(key.to_string())
                            .or_insert_with(|| VecDeque::with_capacity(HISTORY_CAP));
                        if ring.len() >= HISTORY_CAP {
                            ring.pop_front();
                        }
                        ring.push_back(n.min(100));
                    }
                }
                self.activity = s
                    .activity
                    .or_else(|| activity_from_raw_metrics(&s.metrics))
                    .map(|act| {
                        let ttl_ms = if act.remaining_ms > 0 {
                            act.remaining_ms.max(500)
                        } else {
                            30_000
                        };
                        (act, Instant::now() + Duration::from_millis(ttl_ms))
                    });
                let now = Instant::now();
                self.badges = if !s.badges.is_empty() {
                    s.badges
                        .into_iter()
                        .map(|b| {
                            let ttl_ms = if b.remaining_ms > 0 {
                                b.remaining_ms.max(500)
                            } else {
                                600_000
                            };
                            (b.name, now + Duration::from_millis(ttl_ms))
                        })
                        .collect()
                } else {
                    s.metrics
                        .get("badge.active")
                        .map(|csv| {
                            csv.split(',')
                                .map(str::trim)
                                .filter(|t| !t.is_empty())
                                .map(|name| (name.to_string(), now + Duration::from_secs(600)))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                self.metrics = s.metrics;
                self.overlay = s.overlay.map(|ov| {
                    let deadline = Instant::now() + Duration::from_millis(ov.remaining_ms.max(500));
                    (ov, deadline)
                });
            }
            SseMsg::Log(entries) => {
                self.log = entries;
            }
            SseMsg::Devices(inv) => {
                self.devices = inv.devices;
            }
            SseMsg::Bye | SseMsg::Disconnected => {
                // Keep `host_name` in RAM for Named Idle; clear live metrics & overlays.
                self.connected = false;
                self.metrics.clear();
                self.devices.clear();
                self.overlay = None;
                self.activity = None;
                self.badges.clear();
            }
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if let Some((_, deadline)) = &self.overlay
            && now >= *deadline
        {
            self.overlay = None;
        }
        if let Some((_, deadline)) = &self.activity
            && now >= *deadline
        {
            self.activity = None;
        }
        self.badges.retain(|(_, exp)| *exp > now);
    }
}

fn activity_from_raw_metrics(metrics: &BTreeMap<String, String>) -> Option<PulseActivity> {
    let get = |key: &str| {
        metrics
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    };
    let parse = |value: &str| -> Option<u8> {
        let raw = value.trim_matches(' ');
        let raw = raw.strip_suffix('%').unwrap_or(raw);
        let (whole, frac) = match raw.split_once('.') {
            Some((_, "")) => return None,
            Some(pair) => pair,
            None => (raw, ""),
        };
        if whole.is_empty()
            || !whole
                .bytes()
                .chain(frac.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let n = whole.parse::<u32>().unwrap_or(100).min(100);
        Some((n + u32::from(frac.as_bytes().first().is_some_and(|d| *d >= b'5'))).min(100) as u8)
    };
    let label = get("progress.label").or_else(|| get("progress.id"));
    let state = get("progress.state");
    let raw = get("progress.pct");
    let (label, pct) = if label.is_some() || state.is_some() || raw.is_some() {
        (label.unwrap_or("TASK"), raw.and_then(parse))
    } else {
        let (key, value) = metrics
            .iter()
            .find(|(k, v)| k.starts_with("progress.") && *k != "progress.count" && !v.is_empty())?;
        let pct = parse(value);
        let name = &key["progress.".len()..];
        let label = if pct.is_none() {
            value.as_str()
        } else if matches!(name, "value" | "") {
            "PROGRESS"
        } else {
            name
        };
        (label, pct)
    };
    let state = if matches!(state, Some("WAIT" | "waiting")) {
        "waiting"
    } else {
        "running"
    }
    .to_string();
    let id = metrics
        .get("progress.id")
        .cloned()
        .unwrap_or_else(|| "progress".into());
    let active_count = metrics
        .get("progress.count")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1);
    Some(PulseActivity {
        id,
        state,
        label: label.to_owned(),
        pct,
        remaining_ms: 30_000,
        active_count,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PulseTarget {
    /// Connect directly to a loopback Suzu service (`127.0.0.1:7899`).
    Direct { addr: String },
    /// Tunnel loopback-only over SSH to a remote Suzu host without exposing LAN ports.
    Ssh { target: String, remote_port: u16 },
}

/// Resolve `suzu pulse [target]` into either a direct loopback address or an SSH tunnel.
pub fn resolve_target(target: Option<&str>, default_host: &str) -> Result<PulseTarget> {
    let default_clean = clean_host_addr(default_host);
    let Some(raw) = target.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(PulseTarget::Direct {
            addr: default_clean,
        });
    };

    if matches!(
        raw.to_ascii_lowercase().as_str(),
        "this" | "local" | "localhost"
    ) {
        return Ok(PulseTarget::Direct {
            addr: default_clean,
        });
    }

    let stripped = clean_host_addr(raw);
    if let Ok(sock) = stripped.parse::<SocketAddr>() {
        if sock.ip().is_loopback() {
            return Ok(PulseTarget::Direct { addr: stripped });
        }
        bail!(
            "suzu is loopback-only; use an SSH target (e.g. `suzu pulse user@{}`) instead of a direct LAN address",
            sock.ip()
        );
    }

    if raw.starts_with('-') {
        bail!("invalid pulse target '{raw}' (must not start with '-')");
    }
    if raw.chars().any(char::is_whitespace) || raw.contains("://") {
        bail!("invalid pulse target '{raw}'");
    }

    let remote_port = default_clean
        .parse::<SocketAddr>()
        .map(|s| s.port())
        .unwrap_or(7899);
    Ok(PulseTarget::Ssh {
        target: raw.to_string(),
        remote_port,
    })
}

fn clean_host_addr(host: &str) -> String {
    host.trim()
        .strip_prefix("http://")
        .unwrap_or(host.trim())
        .trim_end_matches('/')
        .to_string()
}

struct SshTunnel {
    child: Child,
    local_addr: String,
}

impl SshTunnel {
    async fn open(target: &str, remote_port: u16) -> Result<Self> {
        let probe = StdTcpListener::bind("127.0.0.1:0")
            .context("failed to reserve local loopback port for SSH tunnel")?;
        let local_port = probe.local_addr()?.port();
        drop(probe);

        let forward = format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}");
        let mut child = ProcessCommand::new("ssh")
            .args([
                "-N",
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-o",
                "ConnectTimeout=10",
                "-L",
                &forward,
                "--",
                target,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| {
                format!("failed to start `ssh` for `suzu pulse {target}` (is OpenSSH installed?)")
            })?;

        let local_addr = format!("127.0.0.1:{local_port}");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                let mut err_text = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(100),
                        stderr.read_to_string(&mut err_text),
                    )
                    .await;
                }
                let detail = err_text.trim();
                if detail.is_empty() {
                    bail!("ssh tunnel to '{target}' exited with {status}");
                }
                bail!("ssh tunnel to '{target}' failed: {detail}");
            }
            if TcpStream::connect(&local_addr).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        Ok(Self { child, local_addr })
    }
}

// Keep retrying the local SSE connection while the tunnel lives. A dead SSH
// process needs a new forward, which may use a different loopback port.
async fn supervise<F, Fut>(
    mut tunnel: SshTunnel,
    mut reopen: F,
    tx: mpsc::Sender<SseMsg>,
    initial: Duration,
) where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<SshTunnel>>,
{
    let mut delay = initial;
    loop {
        let since = Instant::now();
        tokio::select! {
            _ = tx.closed() => {
                let _ = tunnel.child.kill().await;
                return;
            }
            _ = tunnel.child.wait() => {}
            _ = sse_reader(tunnel.local_addr.clone(), tx.clone(), true) => {
                let _ = tunnel.child.kill().await;
            }
        }
        if tx.send(SseMsg::Disconnected).await.is_err() {
            return;
        }
        if since.elapsed() >= Duration::from_secs(30) {
            delay = initial;
        }
        loop {
            tokio::select! {
                _ = tx.closed() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            delay = (delay * 2).min(Duration::from_secs(30));
            tokio::select! {
                _ = tx.closed() => return,
                result = reopen() => if let Ok(next) = result {
                    tunnel = next;
                    break;
                }
            }
        }
    }
}

pub async fn run(host_addr: String, target: Option<String>) -> Result<()> {
    let resolved = resolve_target(target.as_deref(), &host_addr)?;
    let (tx, mut rx) = mpsc::channel::<SseMsg>(64);
    let (sse_task, source_label) = match resolved {
        PulseTarget::Direct { addr } => (tokio::spawn(sse_reader(addr, tx, false)), None),
        PulseTarget::Ssh {
            target,
            remote_port,
        } => {
            let tunnel = SshTunnel::open(&target, remote_port).await?;
            let label = format!("ssh: {target}");
            (
                tokio::spawn(async move {
                    supervise(
                        tunnel,
                        || SshTunnel::open(&target, remote_port),
                        tx,
                        Duration::from_secs(1),
                    )
                    .await
                }),
                Some(label),
            )
        }
    };

    let result = run_terminal(PulseModel::new(source_label), |model| {
        while let Ok(msg) = rx.try_recv() {
            model.apply(msg);
        }
    });

    drop(rx);
    let mut sse_task = sse_task;
    if tokio::time::timeout(Duration::from_millis(250), &mut sse_task)
        .await
        .is_err()
    {
        sse_task.abort();
        let _ = sse_task.await;
    }
    result
}

const DEMO_LOOP_MS: u64 = 30_000;

/// Generate each step from elapsed time so even a delayed draw lands on the
/// right stage. Only the presentation model sees these messages.
fn demo_messages_at(elapsed_ms: u64) -> Vec<SseMsg> {
    let ms = elapsed_ms % DEMO_LOOP_MS;
    if ms >= 27_000 {
        return vec![SseMsg::Bye];
    }
    let cpu = match ms {
        5_000..10_000 => 42 + (ms - 5_000) / 100,
        10_000..15_000 => 94,
        15_000..20_000 => 82,
        _ => [28, 31, 26, 29, 27][(ms / 500 % 5) as usize],
    };
    let mut metrics = BTreeMap::from([
        ("sys.cpu".into(), cpu.to_string()),
        ("sys.mem".into(), "48".into()),
        (
            "sys.disk".into(),
            if (20_000..22_000).contains(&ms) {
                "92"
            } else {
                "54"
            }
            .into(),
        ),
        ("sys.gpu".into(), "18".into()),
    ]);
    if cpu >= 90 {
        metrics.insert("sys.hot".into(), "cpu".into());
    }

    let waiting = (15_000..20_000).contains(&ms);
    let activity = (5_000..20_000).contains(&ms).then(|| PulseActivity {
        id: "backup".into(),
        label: if waiting {
            "Approve deploy?"
        } else {
            "Archiving workspace"
        }
        .into(),
        state: if waiting { "waiting" } else { "running" }.into(),
        pct: match ms {
            0..7_000 => Some(25),
            7_000..9_000 => Some(55),
            9_000..15_000 => Some(78),
            _ => None,
        },
        remaining_ms: 20_000 - ms,
        active_count: 1,
    });
    let badge = |name: &str| PulseBadge {
        name: name.into(),
        remaining_ms: 600_000,
    };
    let mut badges = vec![badge("lock")];
    if activity.is_some() {
        badges.push(badge(if waiting { "bell" } else { "sync" }));
    }

    let mut log = Vec::new();
    let mut overlay = None;
    // The warning expires before the lower-priority success takes its slot.
    for (at, level, key, text) in [
        (0, "info", "host", "Monitoring started"),
        (20_000, "warn", "storage", "Scratch disk 92%"),
        (22_000, "ok", "backup", "Archive verified"),
    ] {
        if ms < at {
            break;
        }
        log.push(PulseLogEntry {
            level: level.into(),
            key: key.into(),
            text: text.into(),
        });
        if at > 0 && ms < at + 2000 {
            overlay = Some(PulseOverlay {
                level: level.into(),
                key: key.into(),
                text: text.into(),
                remaining_ms: at + 2000 - ms,
            });
        }
    }
    let state = PulseState {
        host_name: "demo-host".into(),
        quiet: ms >= 24_000,
        metrics,
        overlay,
        activity,
        badges,
    };
    vec![SseMsg::State(Box::new(state)), SseMsg::Log(log)]
}

pub fn run_demo() -> Result<()> {
    let mut previous = None;
    run_terminal(PulseModel::new(Some("offline demo".into())), |model| {
        let step = model.started.elapsed().as_millis() as u64 / 500;
        if previous != Some(step) {
            previous = Some(step);
            for msg in demo_messages_at(step * 500) {
                model.apply(msg);
            }
        }
    })
}

// Install the guard before the first fallible terminal operation after raw
// mode. Attempt each cleanup even when the preceding operation failed.
struct RestoreTerminal;
impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        let _ = execute!(io::stdout(), crossterm::cursor::Show);
        let _ = disable_raw_mode();
    }
}

fn run_terminal(mut model: PulseModel, mut update: impl FnMut(&mut PulseModel)) -> Result<()> {
    enable_raw_mode()?;
    let _restore = RestoreTerminal;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    terminal.clear()?;
    loop {
        update(&mut model);
        model.tick();
        terminal.draw(|f| render(f, &model))?;
        if event::poll(Duration::from_millis(120))?
            && let KeyEvent::Key(key) = event::read()?
            && (matches!(key.code, KeyCode::Char('q') | KeyCode::Esc)
                || (key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL)))
        {
            return Ok(());
        }
    }
}

async fn sse_reader(host_addr: String, tx: mpsc::Sender<SseMsg>, forwarded: bool) {
    sse_reader_with_timeout(host_addr, tx, forwarded, Duration::from_secs(25)).await;
}

async fn sse_reader_with_timeout(
    host_addr: String,
    tx: mpsc::Sender<SseMsg>,
    forwarded: bool,
    read_timeout: Duration,
) {
    let mut refused = 0;
    let clean_host = host_addr
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string();

    loop {
        if let Ok(Ok(stream)) =
            tokio::time::timeout(read_timeout, TcpStream::connect(&clean_host)).await
        {
            refused = 0;
            let (read_half, mut write_half) = stream.into_split();
            let req = format!(
                "GET /api/v1/events?client=pulse HTTP/1.1\r\nHost: {clean_host}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n"
            );
            if matches!(
                tokio::time::timeout(read_timeout, write_half.write_all(req.as_bytes())).await,
                Ok(Ok(()))
            ) {
                let _ = read_events(read_half, &tx, read_timeout).await;
            }
            let _ = tx.send(SseMsg::Disconnected).await;
        } else if forwarded {
            refused += 1;
            if refused >= 5 {
                return;
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn read_events(
    mut read: impl tokio::io::AsyncRead + Unpin,
    tx: &mpsc::Sender<SseMsg>,
    limit: Duration,
) -> Result<()> {
    use crate::http_client::{MAX_BODY, ResponseDecoder};
    let mut decoder = ResponseDecoder::default();
    let mut buffer = [0; 8192];
    let mut body = Vec::new();
    let mut line = Vec::new();
    let mut event = String::new();
    let mut data = String::new();
    let mut size = 0;
    let mut deadline = tokio::time::Instant::now() + limit;
    loop {
        let n = tokio::time::timeout_at(deadline, read.read(&mut buffer)).await??;
        if n == 0 {
            return Ok(());
        }
        decoder.push(&buffer[..n], &mut body)?;
        if let Some(code) = decoder.status {
            anyhow::ensure!(
                code == 200 && decoder.event_stream,
                "invalid event stream response"
            );
        }
        for b in body.drain(..) {
            size += 1;
            anyhow::ensure!(size <= MAX_BODY, "oversized SSE event");
            if b != b'\n' {
                line.push(b);
                continue;
            }
            let field = std::str::from_utf8(&line)?.trim_end_matches('\r');
            if field.is_empty() {
                if !data.is_empty()
                    && tokio::time::timeout_at(deadline, dispatch_sse(&event, &data, tx)).await?
                {
                    deadline = tokio::time::Instant::now() + limit;
                }
                event.clear();
                data.clear();
                size = 0;
            } else if let Some(v) = field.strip_prefix("event:") {
                event = v.trim().to_owned();
            } else if let Some(v) = field.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(v.strip_prefix(' ').unwrap_or(v));
            }
            line.clear();
        }
        if decoder.done() {
            return Ok(());
        }
    }
}

async fn dispatch_sse(event: &str, data: &str, tx: &mpsc::Sender<SseMsg>) -> bool {
    let msg = match event {
        "state" => serde_json::from_str(data)
            .ok()
            .map(|v| SseMsg::State(Box::new(v))),
        "log" => serde_json::from_str(data).ok().map(SseMsg::Log),
        "devices" => serde_json::from_str(data).ok().map(SseMsg::Devices),
        "bye" => Some(SseMsg::Bye),
        "heartbeat" => return serde_json::from_str::<u64>(data).is_ok(),
        _ => None,
    };
    match msg {
        Some(msg) => tx.send(msg).await.is_ok(),
        None => false,
    }
}

fn render(frame: &mut ratatui::Frame, model: &PulseModel) {
    let area = frame.area();
    let bg = Color::Rgb(11, 15, 24);
    frame.render_widget(Block::default().style(Style::default().bg(bg)), area);

    if !model.connected {
        render_idle(frame, area, model);
        return;
    }

    let accent = if model.quiet {
        Color::Rgb(84, 112, 120)
    } else {
        Color::Rgb(78, 205, 196)
    };
    let dim = Color::Rgb(110, 130, 145);
    let fg = if model.quiet {
        Color::Rgb(145, 155, 165)
    } else {
        Color::Rgb(235, 238, 242)
    };

    let has_overlay = model.overlay.is_some();
    let has_activity = model.activity.is_some();
    let show_log = area.height >= 20;

    let mut constraints = vec![Constraint::Length(3)];
    if has_overlay {
        constraints.push(Constraint::Length(5));
    }
    if has_activity {
        constraints.push(Constraint::Length(3));
    }
    constraints.push(Constraint::Min(8));
    if show_log {
        constraints.push(Constraint::Length(6));
    }
    constraints.push(Constraint::Length(1));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints(constraints)
        .split(area);

    let mut idx = 0;

    // 1. Header with bounce-scrolled hostname if narrow
    let raw_name = model.host_name.as_deref().unwrap_or("SUZU");
    let header_w = chunks[idx].width.saturating_sub(28) as usize;
    let display_name = bounce_scroll(
        raw_name,
        header_w.max(8),
        model.started.elapsed(),
        model.quiet,
    );
    let status_tag = if model.quiet { " QUIET " } else { " LIVE " };
    let mut header_spans = vec![
        Span::styled(
            format!(" {display_name} "),
            Style::default().fg(fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ●", Style::default().fg(accent)),
        Span::styled(status_tag, Style::default().fg(dim)),
        Span::styled(
            format!("  devices: {}", model.devices.len()),
            Style::default().fg(dim),
        ),
    ];
    if !model.badges.is_empty() {
        let now = Instant::now();
        header_spans.push(Span::styled(
            "  │ ",
            Style::default().fg(Color::Rgb(50, 66, 84)),
        ));
        for (i, (name, exp)) in model.badges.iter().enumerate() {
            if i > 0 {
                header_spans.push(Span::raw(" "));
            }
            let (glyph, col) = badge_style(name, model.quiet);
            let secs = exp.saturating_duration_since(now).as_secs();
            let rem = if secs >= 60 {
                format!("{}m", secs.div_ceil(60))
            } else {
                format!("{secs}s")
            };
            header_spans.push(Span::styled(
                format!("{glyph} {name}"),
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            ));
            header_spans.push(Span::styled(format!("({rem})"), Style::default().fg(dim)));
        }
    }
    let header = Paragraph::new(Line::from(header_spans)).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(Style::default().fg(Color::Rgb(34, 46, 62))),
    );
    frame.render_widget(header, chunks[idx]);
    idx += 1;

    // 2. Timed Event Overlay (if active)
    if let Some((ov, _)) = &model.overlay {
        let color = level_color(&ov.level);
        let title = format!(" {} · {} ", ov.level.to_ascii_uppercase(), ov.key);
        let text = if ov.text.is_empty() {
            ov.key.clone()
        } else {
            ov.text.clone()
        };
        let banner = Paragraph::new(Line::from(Span::styled(
            text,
            Style::default().fg(fg).add_modifier(Modifier::BOLD),
        )))
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(Span::styled(
                    title,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(color)),
        );
        frame.render_widget(banner, chunks[idx]);
        idx += 1;
    }

    // 2b. Work in progress strip (below urgent overlay, above telemetry)
    if let Some((act, _)) = &model.activity {
        let is_waiting = act.state.eq_ignore_ascii_case("waiting");
        let badge_color = if model.quiet {
            accent
        } else if is_waiting {
            Color::Rgb(248, 178, 72)
        } else {
            accent
        };
        let state_tag = if is_waiting { "WAITING" } else { "RUNNING" };
        let extra = if act.active_count > 1 {
            format!(" (+{} more)", act.active_count - 1)
        } else {
            String::new()
        };
        let title = format!(" {state_tag} · {}{extra} ", act.id);
        let block = Block::default()
            .title(Span::styled(
                title,
                Style::default()
                    .fg(badge_color)
                    .add_modifier(Modifier::BOLD),
            ))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(badge_color));

        if let Some(pct) = act.pct {
            let clamped = pct.min(100);
            let gauge = Gauge::default()
                .block(block)
                .gauge_style(Style::default().fg(badge_color).bg(Color::Rgb(24, 34, 48)))
                .percent(u16::from(clamped))
                .label(Span::styled(
                    format!("{}  ({clamped}%)", act.label),
                    Style::default().fg(fg).add_modifier(Modifier::BOLD),
                ));
            frame.render_widget(gauge, chunks[idx]);
        } else {
            let spinner = if model.quiet {
                "·"
            } else {
                const FRAMES: [&str; 4] = ["·  ", "•  ", " • ", "  ·"];
                FRAMES[((model.started.elapsed().as_millis() / 350) % 4) as usize]
            };
            let line = Paragraph::new(Line::from(vec![
                Span::styled(format!(" {spinner} "), Style::default().fg(badge_color)),
                Span::styled(act.label.clone(), Style::default().fg(fg)),
            ]))
            .block(block);
            frame.render_widget(line, chunks[idx]);
        }
        idx += 1;
    }

    // 3. Metrics grid (responsive 1-col or 2-col with sparklines)
    render_metrics(frame, chunks[idx], model, fg, dim, accent);
    idx += 1;

    // 4. Recent Event Log (when space permits)
    if show_log {
        let lines: Vec<Line> = model
            .log
            .iter()
            .rev()
            .take(4)
            .map(|e| {
                Line::from(vec![
                    Span::styled(
                        format!("{:<5} ", e.level.to_ascii_uppercase()),
                        Style::default()
                            .fg(level_color(&e.level))
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("{} ", e.key), Style::default().fg(fg)),
                    Span::styled(e.text.clone(), Style::default().fg(dim)),
                ])
            })
            .collect();
        let log_widget = Paragraph::new(if lines.is_empty() {
            vec![Line::from(Span::styled(
                "No recent events",
                Style::default().fg(dim),
            ))]
        } else {
            lines
        })
        .block(
            Block::default()
                .title(Span::styled(" Recent Events ", Style::default().fg(dim)))
                .borders(Borders::TOP)
                .border_style(Style::default().fg(Color::Rgb(34, 46, 62))),
        );
        frame.render_widget(log_widget, chunks[idx]);
        idx += 1;
    }

    // 5. Footer
    let footer_text = match &model.source_label {
        Some(src) => format!("suzu pulse · {src}  ·  q / Esc to exit"),
        None => "suzu pulse  ·  q / Esc to exit".to_string(),
    };
    let footer = Paragraph::new(Line::from(Span::styled(
        footer_text,
        Style::default().fg(dim),
    )))
    .alignment(Alignment::Right);
    frame.render_widget(footer, chunks[idx]);
}

fn render_metrics(
    frame: &mut ratatui::Frame,
    area: Rect,
    model: &PulseModel,
    fg: Color,
    dim: Color,
    accent: Color,
) {
    let mut cards: Vec<(&str, &str, u16)> = Vec::new();
    for (key, label) in [
        ("sys.cpu", "CPU"),
        ("sys.mem", "MEM"),
        ("sys.disk", "DISK"),
        ("sys.gpu", "GPU"),
    ] {
        if let Some(val) = model.metrics.get(key)
            && let Ok(pct) = val.trim().parse::<u16>()
        {
            cards.push((key, label, pct.min(100)));
        }
    }

    if cards.is_empty() {
        let p = Paragraph::new("Waiting for telemetry…")
            .alignment(Alignment::Center)
            .style(Style::default().fg(dim));
        frame.render_widget(p, area);
        return;
    }

    let two_col = area.width >= 68 && cards.len() > 1;
    let rows_needed = if two_col {
        cards.len().div_ceil(2)
    } else {
        cards.len()
    };
    let row_constraints: Vec<Constraint> = (0..rows_needed)
        .map(|_| Constraint::Ratio(1, rows_needed as u32))
        .collect();
    let row_areas = Layout::default()
        .direction(Direction::Vertical)
        .constraints(row_constraints)
        .split(area);

    let hot_raw = model.metrics.get("sys.hot").map(String::as_str);
    let blink_off = hot_blink_hidden(model.started.elapsed(), model.quiet);
    let hot_fg = Color::Rgb(255, 148, 38);
    let hot_bg = Color::Rgb(0, 0, 0);
    let hot_track = Color::Rgb(42, 24, 8);

    for (i, (key, label, pct)) in cards.iter().enumerate() {
        let cell = if two_col {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(row_areas[i / 2]);
            cols[i % 2]
        } else {
            row_areas[i]
        };

        let is_hot = is_hot_metric(hot_raw, key);
        let bar_color = if is_hot {
            hot_fg
        } else if model.quiet {
            accent
        } else if *pct >= 90 {
            Color::Rgb(240, 88, 80)
        } else if *pct >= 75 {
            Color::Rgb(248, 178, 72)
        } else {
            accent
        };

        let pct_str = format!("{pct}%");
        let title_spans = if is_hot {
            let num_text = if blink_off {
                " ".repeat(pct_str.len())
            } else {
                pct_str.clone()
            };
            Line::from(vec![
                Span::styled(
                    format!(" {label}  "),
                    Style::default().fg(hot_fg).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{num_text} "),
                    Style::default().fg(hot_fg).add_modifier(Modifier::BOLD),
                ),
            ])
        } else {
            Line::from(Span::styled(
                format!(" {label}  {pct_str} "),
                Style::default().fg(fg).add_modifier(Modifier::BOLD),
            ))
        };

        let mut block = Block::default()
            .title(title_spans)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(if is_hot {
                hot_fg
            } else {
                Color::Rgb(32, 44, 58)
            }));
        if is_hot {
            block = block.style(Style::default().bg(hot_bg));
        }
        let inner = block.inner(cell);
        frame.render_widget(block, cell);

        let track_bg = if is_hot {
            hot_track
        } else {
            Color::Rgb(24, 34, 46)
        };

        if inner.height >= 3 {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(1), Constraint::Length(1)])
                .split(inner);
            let data: Vec<u64> = model
                .history
                .get(*key)
                .map(|r| r.iter().copied().collect())
                .unwrap_or_else(|| vec![u64::from(*pct)]);
            let mut spark = Sparkline::default()
                .data(&data)
                .max(100)
                .style(Style::default().fg(bar_color));
            if is_hot {
                spark = spark.style(Style::default().fg(bar_color).bg(hot_bg));
            }
            frame.render_widget(spark, parts[0]);

            let gauge = Gauge::default()
                .percent(*pct)
                .label("")
                .gauge_style(Style::default().fg(bar_color).bg(track_bg));
            frame.render_widget(gauge, parts[1]);
        } else {
            let gauge_label = if is_hot && blink_off {
                String::new()
            } else {
                pct_str
            };
            let gauge = Gauge::default()
                .percent(*pct)
                .label(gauge_label)
                .gauge_style(Style::default().fg(bar_color).bg(track_bg));
            frame.render_widget(gauge, inner);
        }
    }
}

fn render_idle(frame: &mut ratatui::Frame, area: Rect, model: &PulseModel) {
    let phase = (model.started.elapsed().as_millis() / 900) as usize;
    let dim = Color::Rgb(92, 112, 128);
    let gold = Color::Rgb(232, 184, 104);
    let stars = ["·", "✦", "•", "·", "✧", "·"];

    let mut lines = Vec::new();
    let pad = area.height.saturating_sub(7) / 2;
    for _ in 0..pad {
        lines.push(Line::from(""));
    }

    let constellation: Vec<Span> = (0..6)
        .flat_map(|i| {
            let bright = i == phase % 6;
            let sym = if bright { "✦" } else { stars[i] };
            let color = if bright { gold } else { dim };
            vec![Span::styled(
                format!("   {sym}   "),
                Style::default().fg(color),
            )]
        })
        .collect();
    lines.push(Line::from(constellation));
    lines.push(Line::from(""));

    match &model.host_name {
        Some(name) => {
            lines.push(Line::from(Span::styled(
                name.clone(),
                Style::default()
                    .fg(Color::Rgb(210, 218, 226))
                    .add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(Span::styled(
                "IDLE · waiting for host",
                Style::default().fg(dim),
            )));
        }
        None => {
            let waiting = match &model.source_label {
                Some(src) => format!("SUZU · waiting for service ({src})"),
                None => "SUZU · waiting for service".to_string(),
            };
            lines.push(Line::from(Span::styled(waiting, Style::default().fg(dim))));
        }
    }

    let p = Paragraph::new(lines).alignment(Alignment::Center);
    frame.render_widget(p, area);
}

fn is_hot_metric(hot_csv: Option<&str>, key: &str) -> bool {
    let Some(raw) = hot_csv else {
        return false;
    };
    let needle = key.strip_prefix("sys.").unwrap_or(key);
    raw.split(',')
        .map(str::trim)
        .any(|tok| !tok.is_empty() && tok.eq_ignore_ascii_case(needle))
}

fn hot_blink_hidden(elapsed: Duration, quiet: bool) -> bool {
    !quiet && (elapsed.as_millis() % 900) >= 650
}

fn badge_style(name: &str, quiet: bool) -> (&'static str, Color) {
    let (glyph, col) = match name {
        "lock" => ("#", Color::Rgb(56, 212, 232)),
        "alert" => ("!", Color::Rgb(255, 168, 48)),
        "bell" => ("*", Color::Rgb(248, 212, 88)),
        "sync" => ("~", Color::Rgb(88, 168, 255)),
        "eye" => ("@", Color::Rgb(184, 136, 255)),
        "bolt" => ("+", Color::Rgb(255, 224, 72)),
        "heart" => ("<3", Color::Rgb(255, 88, 120)),
        "wrench" => ("/", Color::Rgb(184, 200, 216)),
        _ => ("•", Color::Rgb(180, 195, 210)),
    };
    if quiet {
        (glyph, Color::Rgb(125, 140, 152))
    } else {
        (glyph, col)
    }
}

fn level_color(level: &str) -> Color {
    match level {
        "error" => Color::Rgb(240, 88, 80),
        "warn" => Color::Rgb(248, 178, 72),
        "ok" => Color::Rgb(78, 205, 196),
        _ => Color::Rgb(120, 175, 240),
    }
}

/// Gentle ping-pong scroll for long hostnames (matches hardware burn-in design).
fn bounce_scroll(text: &str, max_chars: usize, elapsed: Duration, quiet: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    if quiet {
        return chars[..max_chars].iter().collect();
    }
    let span = chars.len() - max_chars;
    let step = (elapsed.as_millis() / 450) as usize;
    let cycle = span * 2;
    let pos = step % cycle;
    let offset = if pos <= span { pos } else { cycle - pos };
    chars[offset..offset + max_chars].iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_local_direct_and_ssh_pulse_targets() {
        assert_eq!(
            resolve_target(None, "127.0.0.1:7899").unwrap(),
            PulseTarget::Direct {
                addr: "127.0.0.1:7899".into()
            }
        );
        for local in ["this", "THIS", "local", "localhost"] {
            assert_eq!(
                resolve_target(Some(local), "127.0.0.1:7899").unwrap(),
                PulseTarget::Direct {
                    addr: "127.0.0.1:7899".into()
                }
            );
        }
        assert_eq!(
            resolve_target(Some("http://127.0.0.1:8080/"), "127.0.0.1:7899").unwrap(),
            PulseTarget::Direct {
                addr: "127.0.0.1:8080".into()
            }
        );
        assert_eq!(
            resolve_target(Some("stone-a"), "127.0.0.1:7899").unwrap(),
            PulseTarget::Ssh {
                target: "stone-a".into(),
                remote_port: 7899
            }
        );
        assert_eq!(
            resolve_target(Some("stone@192.168.1.195"), "127.0.0.1:8080").unwrap(),
            PulseTarget::Ssh {
                target: "stone@192.168.1.195".into(),
                remote_port: 8080
            }
        );
        assert!(resolve_target(Some("-oProxyCommand=evil"), "127.0.0.1:7899").is_err());
        assert!(resolve_target(Some("stone a"), "127.0.0.1:7899").is_err());
        assert!(resolve_target(Some("192.168.1.10:7899"), "127.0.0.1:7899").is_err());
    }

    fn spawn_exiting_child() -> Child {
        #[cfg(unix)]
        let mut cmd = ProcessCommand::new("true");
        #[cfg(windows)]
        let mut cmd = ProcessCommand::new("cmd.exe");
        #[cfg(windows)]
        cmd.args(["/C", "exit 0"]);
        cmd.kill_on_drop(true).spawn().unwrap()
    }

    fn spawn_long_lived_child() -> Result<Child> {
        #[cfg(unix)]
        let mut cmd = ProcessCommand::new("sleep");
        #[cfg(unix)]
        cmd.arg("10");
        #[cfg(windows)]
        let mut cmd = ProcessCommand::new("ping");
        #[cfg(windows)]
        cmd.args(["-n", "11", "127.0.0.1"]).stdout(Stdio::null());
        Ok(cmd.kill_on_drop(true).spawn()?)
    }

    #[tokio::test]
    async fn incomplete_headers_disconnect_on_eof_or_one_read_timeout() {
        for close in [true, false] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let (tx, mut rx) = mpsc::channel(2);
            let task = tokio::spawn(sse_reader_with_timeout(
                addr,
                tx,
                false,
                Duration::from_millis(600),
            ));
            let (mut peer, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
                .await
                .unwrap()
                .unwrap();
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n")
                .await
                .unwrap();
            let deadline = if close {
                peer.shutdown().await.unwrap();
                Duration::from_millis(400)
            } else {
                // A second read timeout in the SSE body would take 1200 ms.
                Duration::from_millis(1000)
            };
            let message = tokio::time::timeout(deadline, rx.recv()).await;
            task.abort();
            assert!(matches!(message, Ok(Some(SseMsg::Disconnected))));
        }
    }

    #[tokio::test]
    async fn exited_tunnel_retries_until_a_new_forward_delivers_events() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let tunnel = SshTunnel {
            child: spawn_exiting_child(),
            local_addr: "127.0.0.1:0".into(),
        };
        let (tx, mut rx) = mpsc::channel(8);
        let mut attempt = 0;
        let task = tokio::spawn(supervise(
            tunnel,
            move || {
                attempt += 1;
                let local_addr = addr.clone();
                async move {
                    if attempt == 1 {
                        bail!("temporarily offline");
                    }
                    Ok(SshTunnel {
                        child: spawn_long_lived_child()?,
                        local_addr,
                    })
                }
            },
            tx,
            Duration::from_millis(10),
        ));
        tokio::time::timeout(Duration::from_secs(3), async {
            assert!(matches!(rx.recv().await, Some(SseMsg::Disconnected)));
            let (mut stream, _) = listener.accept().await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: log\ndata: []\n\n")
                .await
                .unwrap();
            assert!(matches!(rx.recv().await, Some(SseMsg::Log(_))));
            drop(rx);
            task.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[test]
    fn demo_covers_every_stage_and_reconnects_without_io() {
        let mut model = PulseModel::new(Some("offline demo".into()));
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        for ms in (0..=DEMO_LOOP_MS).step_by(500) {
            for msg in demo_messages_at(ms) {
                model.apply(msg);
            }
            terminal.draw(|f| render(f, &model)).unwrap();
            let t = ms % DEMO_LOOP_MS;
            assert_eq!(model.host_name.as_deref(), Some("demo-host"));
            assert_eq!(model.connected, t < 27_000);
            if !model.connected {
                assert!(
                    model.metrics.is_empty() && model.badges.is_empty() && model.activity.is_none()
                );
                continue;
            }
            assert_eq!(model.quiet, t >= 24_000);
            assert_eq!(
                model.metrics.get("sys.hot").map(String::as_str),
                (10_000..15_000).contains(&t).then_some("cpu")
            );
            let names: Vec<_> = model.badges.iter().map(|b| b.0.as_str()).collect();
            match t {
                5_000..15_000 => {
                    assert_eq!(names, ["lock", "sync"]);
                    let a = &model.activity.as_ref().unwrap().0;
                    assert_eq!(a.state, "running");
                    assert_eq!(
                        a.pct,
                        Some(if t < 7000 {
                            25
                        } else if t < 9000 {
                            55
                        } else {
                            78
                        })
                    );
                }
                15_000..20_000 => {
                    assert_eq!(names, ["lock", "bell"]);
                    let a = &model.activity.as_ref().unwrap().0;
                    assert_eq!(a.state, "waiting");
                    assert_eq!(a.label, "Approve deploy?");
                    assert_eq!(a.pct, None);
                    assert_eq!(model.metrics["sys.cpu"], "82");
                }
                _ => {
                    assert_eq!(names, ["lock"]);
                    assert!(model.activity.is_none());
                }
            }
            assert_eq!(
                model
                    .overlay
                    .as_ref()
                    .map(|(o, _)| (o.level.as_str(), o.text.as_str())),
                match t {
                    20_000..22_000 => Some(("warn", "Scratch disk 92%")),
                    22_000..24_000 => Some(("ok", "Archive verified")),
                    _ => None,
                }
            );
            assert_eq!(
                model.log.len(),
                1 + usize::from(t >= 20_000) + usize::from(t >= 22_000)
            );
        }
    }

    #[test]
    fn pulse_model_tracks_activity_fallback_expiry_and_disconnect() {
        let mut model = PulseModel::new(None);

        // Structured activity payload from v0.4 daemon.
        let state = PulseState {
            host_name: "workstation".into(),
            metrics: BTreeMap::new(),
            overlay: None,
            activity: Some(PulseActivity {
                id: "build".into(),
                state: "running".into(),
                label: "Compiling".into(),
                pct: Some(42),
                remaining_ms: 15_000,
                active_count: 2,
            }),
            quiet: false,
            badges: vec![PulseBadge {
                name: "lock".into(),
                remaining_ms: 120_000,
            }],
        };
        model.apply(SseMsg::State(Box::new(state)));
        assert!(model.connected);
        assert_eq!(model.badges.len(), 1);
        assert_eq!(model.badges[0].0, "lock");
        let (act, _) = model.activity.as_ref().expect("activity set");
        assert_eq!(act.id, "build");
        assert_eq!(act.pct, Some(42));
        assert_eq!(act.active_count, 2);

        // Fallback to raw progress.* metrics when structured activity is absent.
        let mut raw_metrics = BTreeMap::new();
        raw_metrics.insert("progress.id".into(), "review".into());
        raw_metrics.insert("progress.state".into(), "waiting".into());
        raw_metrics.insert("progress.label".into(), "Approve deploy?".into());
        raw_metrics.insert("progress.count".into(), "3".into());
        model.apply(SseMsg::State(Box::new(PulseState {
            host_name: "workstation".into(),
            metrics: raw_metrics,
            overlay: None,
            activity: None,
            quiet: false,
            badges: Vec::new(),
        })));
        let (act, _) = model.activity.as_ref().expect("fallback activity set");
        assert_eq!(act.id, "review");
        assert_eq!(act.state, "waiting");
        assert_eq!(act.label, "Approve deploy?");
        assert_eq!(act.pct, None);
        assert_eq!(act.active_count, 3);

        // Expiry in tick() clears stale activity automatically.
        if let Some((_, deadline)) = model.activity.as_mut() {
            *deadline = Instant::now() - Duration::from_secs(1);
        }
        model.tick();
        assert!(model.activity.is_none());

        // Disconnecting clears live activity while preserving host_name for Named Idle.
        model.apply(SseMsg::State(Box::new(PulseState {
            host_name: "workstation".into(),
            metrics: BTreeMap::new(),
            overlay: None,
            activity: Some(PulseActivity {
                id: "deploy".into(),
                state: "running".into(),
                label: "Uploading".into(),
                pct: Some(80),
                remaining_ms: 20_000,
                active_count: 1,
            }),
            quiet: false,
            badges: Vec::new(),
        })));
        assert!(model.activity.is_some());
        model.apply(SseMsg::Disconnected);
        assert!(!model.connected);
        assert!(model.activity.is_none());
        assert_eq!(model.host_name.as_deref(), Some("workstation"));

        assert!(is_hot_metric(Some("cpu,disk"), "sys.cpu"));
        assert!(is_hot_metric(Some("cpu, disk"), "disk"));
        assert!(!is_hot_metric(Some("cpu,disk"), "sys.mem"));
        assert!(!hot_blink_hidden(Duration::from_millis(640), false));
        assert!(hot_blink_hidden(Duration::from_millis(700), false));
        assert!(!hot_blink_hidden(Duration::from_millis(700), true));
    }
    #[test]
    fn shared_legacy_progress_cases() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/progress.json");
        if !path.exists() {
            return;
        }
        type Case = (BTreeMap<String, String>, String, Option<u8>, String);
        let cases: Vec<Case> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for (metrics, label, pct, state) in cases {
            let row = activity_from_raw_metrics(&metrics).unwrap();
            assert_eq!((row.label, row.pct, row.state), (label, pct, state));
        }
    }
    #[tokio::test]
    async fn empty_or_malformed_blocks_do_not_renew_liveness() {
        use tokio::io::AsyncWriteExt;
        let (tx, _rx) = mpsc::channel(2);
        let (stream, mut peer) = tokio::io::duplex(1024);
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        let task = tokio::spawn(async move {
            loop {
                if peer
                    .write_all(b"\n: ping\n\nevent: state\ndata: bad\n\n")
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            read_events(stream, &tx, Duration::from_millis(120)),
        )
        .await
        .unwrap();
        assert!(result.is_err());
        task.await.unwrap();
        assert!(dispatch_sse("heartbeat", "123", &tx).await);
        assert!(!dispatch_sse("heartbeat", "invalid", &tx).await);
        assert!(dispatch_sse("log", "[]", &tx).await);
    }

    #[tokio::test]
    async fn fragmented_sse_and_invalid_responses() {
        let (tx, mut rx) = mpsc::channel(2);
        let mut response=b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/event-stream\r\n\r\n".to_vec();
        for b in b"event: log\ndata: []\n\n" {
            response.extend_from_slice(b"1\r\n");
            response.push(*b);
            response.extend_from_slice(b"\r\n");
        }
        response.extend_from_slice(b"0\r\n\r\n");
        read_events(response.as_slice(), &tx, Duration::from_secs(1))
            .await
            .unwrap();
        assert!(matches!(rx.try_recv(), Ok(SseMsg::Log(_))));
        for code in [302, 400, 503] {
            let raw = format!("HTTP/1.1 {code} Bad\r\nContent-Type: text/event-stream\r\n\r\n");
            assert!(
                read_events(raw.as_bytes(), &tx, Duration::from_secs(1))
                    .await
                    .is_err()
            );
        }
    }
}
