//! `suzu doctor` — one-command environment, daemon, overlay, and serial health check.

use std::ffi::OsStr;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use serde::Serialize;
use suzu::device::DeviceInventory;
use suzu::device::manifest::BoardManifest;
use suzu::snapshot::SnapshotView;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Self::Ok => "OK  ",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

#[derive(Serialize)]
struct Check {
    level: Level,
    area: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}

pub struct DoctorOptions {
    pub devices_dir: Option<PathBuf>,
    pub json: bool,
    pub check: bool,
}

#[derive(Default, Serialize)]
struct Summary {
    ok: usize,
    warn: usize,
    fail: usize,
}

#[derive(Serialize)]
struct Diagnosis<'a> {
    healthy: bool,
    summary: Summary,
    checks: &'a [Check],
}

struct Report {
    checks: Vec<Check>,
}

impl Report {
    fn new() -> Self {
        Self { checks: Vec::new() }
    }

    fn ok(&mut self, area: &'static str, message: impl Into<String>) {
        self.checks.push(Check {
            level: Level::Ok,
            area,
            message: message.into(),
            hint: None,
        });
    }

    fn warn(&mut self, area: &'static str, message: impl Into<String>, hint: impl Into<String>) {
        self.checks.push(Check {
            level: Level::Warn,
            area,
            message: message.into(),
            hint: Some(hint.into()),
        });
    }

    #[allow(dead_code)]
    fn fail(&mut self, area: &'static str, message: impl Into<String>, hint: impl Into<String>) {
        self.checks.push(Check {
            level: Level::Fail,
            area,
            message: message.into(),
            hint: Some(hint.into()),
        });
    }

    fn is_healthy(&self) -> bool {
        self.checks
            .iter()
            .any(|c| c.area == "service" && c.level == Level::Ok)
            && !self.checks.iter().any(|c| c.level == Level::Fail)
    }

    fn diagnosis(&self) -> Diagnosis<'_> {
        let mut summary = Summary::default();
        for c in &self.checks {
            match c.level {
                Level::Ok => summary.ok += 1,
                Level::Warn => summary.warn += 1,
                Level::Fail => summary.fail += 1,
            }
        }
        Diagnosis {
            healthy: self.is_healthy(),
            summary,
            checks: &self.checks,
        }
    }
}

impl Diagnosis<'_> {
    fn exit_code(&self, check: bool) -> ExitCode {
        if self.summary.fail > 0 || (check && !self.healthy) {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }

    fn print(&self, json: bool) -> anyhow::Result<()> {
        if json {
            println!("{}", serde_json::to_string_pretty(self)?);
        } else {
            for c in self.checks {
                println!("[{}] {:<10} {}", c.level.tag(), c.area, c.message);
                if let Some(hint) = &c.hint {
                    println!("                 hint: {hint}");
                }
            }
            let Summary { ok, warn, fail } = self.summary;
            println!();
            println!("Summary: {ok} ok, {warn} warn, {fail} fail");
        }
        Ok(())
    }
}

pub fn run(
    host: &str,
    options: DoctorOptions,
    http_get: impl Fn(&str, &str) -> anyhow::Result<String>,
) -> anyhow::Result<ExitCode> {
    let mut report = Report::new();

    check_binary_and_path(&mut report);
    check_service(host, &http_get, &mut report);
    check_manifest(options.devices_dir, &mut report);
    check_os_serial(&mut report);

    let diagnosis = report.diagnosis();
    diagnosis.print(options.json)?;
    Ok(diagnosis.exit_code(options.check))
}

fn check_binary_and_path(report: &mut Report) {
    let ver = env!("CARGO_PKG_VERSION");
    let exe = std::env::current_exe().ok();
    let exe_desc = exe
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "unknown".into());
    report.ok("binary", format!("suzu {ver} ({exe_desc})"));

    let path_var = std::env::var_os("PATH");
    if let Some(found) = find_on_path(path_var.as_deref(), exe_filename()) {
        report.ok(
            "path",
            format!("`suzu` resolves on PATH ({})", found.display()),
        );
    } else {
        #[cfg(windows)]
        let hint = "run `suzu install` (or add suzu's folder to your User PATH)";
        #[cfg(not(windows))]
        let hint = "run `suzu install`, then open a new login shell or add the installation directory to PATH";
        report.warn("path", "`suzu` was not found on PATH", hint);
    }
}

fn check_service(
    host: &str,
    http_get: &impl Fn(&str, &str) -> anyhow::Result<String>,
    report: &mut Report,
) {
    match http_get(host, "/api/v1/state") {
        Ok(body) => {
            if let Ok(view) = serde_json::from_str::<SnapshotView>(&body) {
                let quiet = if view.quiet { ", quiet" } else { "" };
                report.ok(
                    "service",
                    format!(
                        "running at http://{host} (host: {}, {} metrics{quiet})",
                        view.host_name,
                        view.metrics.len()
                    ),
                );
            } else {
                report.warn(
                    "service",
                    format!("http://{host} responded with unexpected JSON"),
                    "verify no other service is bound to port 7899",
                );
            }
        }
        Err(_) => {
            report.warn(
                "service",
                format!("not reachable at http://{host}"),
                "start it with `suzu serve` (or enable the system service)",
            );
            return;
        }
    }

    if let Ok(body) = http_get(host, "/api/v1/info")
        && let Ok(info) = serde_json::from_str::<serde_json::Value>(&body)
        && let Some(version) = info["version"].as_str()
    {
        let client = env!("CARGO_PKG_VERSION");
        if version == client {
            report.ok("version", format!("service and CLI both {version}"));
        } else {
            report.warn(
                "version",
                format!("service {version}, CLI {client}"),
                "use matching builds for command compatibility",
            );
        }
        if let Some(interval) = info["sample_ms"].as_u64()
            && let Some(age) = info.get("last_sample_age_ms")
        {
            let stale = interval.saturating_mul(3).max(5000);
            let started = info["started_at_unix_ms"].as_u64().unwrap_or(0);
            let elapsed = suzu::ingest::http_api::unix_now_ms().saturating_sub(started);
            if age.as_u64().unwrap_or(elapsed) > stale {
                report.warn(
                    "telemetry",
                    "service is reachable but samples are stale",
                    "inspect service logs for sampling or publication failures",
                );
            }
        }
        if info["serial_enabled"] == false {
            report.ok("serial", "service discovery and firmware writes disabled");
        } else if let Some(error) = info["serial_error"].as_str() {
            report.warn(
                "serial",
                format!("discovery or worker failed: {error}"),
                "inspect serial service logs and permissions",
            );
        } else if let Some(age) = info.get("last_serial_scan_age_ms") {
            let elapsed = suzu::ingest::http_api::unix_now_ms()
                .saturating_sub(info["started_at_unix_ms"].as_u64().unwrap_or(0));
            if age.as_u64().unwrap_or(elapsed) > 10000 {
                report.warn(
                    "serial",
                    "discovery has stopped refreshing",
                    "inspect serial service logs",
                );
            }
        }
    }

    match http_get(host, "/app/") {
        Ok(_) => report.ok(
            "web-ui",
            format!("available at http://{host}/app/ (`suzu launch`)"),
        ),
        Err(_) => report.warn(
            "web-ui",
            format!("/app/ not served at http://{host}"),
            "restart `suzu serve` without `--no-ui` if you want the web dashboard",
        ),
    }

    if let Ok(body) = http_get(host, "/api/v1/devices")
        && let Ok(inv) = serde_json::from_str::<DeviceInventory>(&body)
    {
        let updates = inv
            .devices
            .iter()
            .filter(|d| d.update_available.is_some())
            .count();
        let busy = inv
            .ports
            .iter()
            .filter(|p| format!("{:?}", p.status).eq_ignore_ascii_case("busy"))
            .count();
        let candidates = inv
            .ports
            .iter()
            .filter(|p| format!("{:?}", p.status).eq_ignore_ascii_case("candidate"))
            .count();

        let summary = format!(
            "{} live, {} candidate, {} busy{}",
            inv.devices.len(),
            candidates,
            busy,
            if updates > 0 {
                format!(", {updates} update(s) available")
            } else {
                String::new()
            }
        );
        if busy > 0 {
            report.warn(
                "devices",
                summary,
                "another process holds a serial port lock; run `suzu list` to inspect",
            );
        } else if candidates > 0 {
            report.ok(
                "devices",
                format!("{summary} (run `suzu setup` to flash new boards)"),
            );
        } else {
            report.ok("devices", summary);
        }
    }
}

fn check_manifest(devices_dir: Option<PathBuf>, report: &mut Report) {
    let extra: Vec<PathBuf> = devices_dir.into_iter().collect();
    let manifest = BoardManifest::load_with_overlays(&extra);
    let total = manifest.boards().len();
    let overlaid = manifest
        .boards()
        .iter()
        .filter(|b| b.source_dir.is_some())
        .count();
    let embedded = total.saturating_sub(overlaid);
    report.ok(
        "boards",
        format!("{total} board(s) loaded ({embedded} embedded, {overlaid} overlaid)"),
    );

    let active_dirs: Vec<String> = BoardManifest::default_overlay_dirs()
        .into_iter()
        .chain(extra)
        .filter(|d| d.is_dir())
        .map(|d| d.display().to_string())
        .collect();
    if active_dirs.is_empty() {
        report.ok("overlays", "no local devices/ overlay directories active");
    } else {
        report.ok("overlays", active_dirs.join(", "));
    }
}

fn check_os_serial(report: &mut Report) {
    #[cfg(target_os = "linux")]
    {
        // 1. Check serial groups
        let groups_out = std::process::Command::new("id")
            .arg("-Gn")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if has_serial_group(&groups_out) {
            report.ok(
                "serial",
                format!("user groups include serial access ({})", groups_out.trim()),
            );
        } else {
            report.warn(
                "serial",
                format!(
                    "user not in suzu-hw/dialout/uucp (groups: {})",
                    groups_out.trim()
                ),
                "run `suzu install` (or `sudo usermod -aG dialout $USER`) and re-login",
            );
        }

        // 2. Check udev rule (standard 60-suzu.rules or declarative NixOS 99-local.rules)
        let udev_rule = Path::new("/etc/udev/rules.d/60-suzu.rules");
        let nixos_udev = Path::new("/etc/udev/rules.d/99-local.rules");
        let udev_contents = if udev_rule.exists() {
            report.ok("udev", format!("{} present", udev_rule.display()));
            std::fs::read_to_string(udev_rule).ok()
        } else if Path::new("/etc/NIXOS").exists()
            && std::fs::read_to_string(nixos_udev)
                .is_ok_and(|s| s.contains("suzu-hw") || s.contains("1a86"))
        {
            report.ok(
                "udev",
                format!(
                    "declarative NixOS rules present in {}",
                    nixos_udev.display()
                ),
            );
            std::fs::read_to_string(nixos_udev).ok()
        } else {
            report.warn(
                "udev",
                format!("{} not installed", udev_rule.display()),
                "run `suzu install` for plug-and-play USB permissions",
            );
            None
        };
        let mm_ignored_by_udev = udev_contents
            .as_deref()
            .is_some_and(|s| s.contains("ID_MM_DEVICE_IGNORE"));

        // 3. Scan /proc/*/comm for known serial hijackers
        let comms = read_linux_proc_comms();
        let hijackers = detect_serial_hijackers(&comms);
        let unmitigated = filter_unmitigated_hijackers(&hijackers, mm_ignored_by_udev);
        if unmitigated.is_empty() {
            if hijackers.is_empty() {
                report.ok("conflicts", "no known serial port hijackers running");
            } else {
                report.ok(
                    "conflicts",
                    "ModemManager active (mitigated for Suzu ports via udev ID_MM_DEVICE_IGNORE)",
                );
            }
        } else {
            report.warn(
                "conflicts",
                format!(
                    "potential serial hijacker(s) active: {}",
                    unmitigated.join(", ")
                ),
                "stop/disable conflicting serial daemons if a USB display stays busy or undetected",
            );
        }
    }

    #[cfg(windows)]
    {
        match crate::win_service::query_service_state(crate::win_service::SERVICE_NAME) {
            Ok(Some(state)) if state == "RUNNING" => {
                report.ok("win-svc", "Windows Service Suzu is RUNNING")
            }
            Ok(Some(state)) => report.warn(
                "win-svc",
                format!("Windows Service Suzu is installed (state: {state})"),
                "start it from Services (services.msc) or run Start-Service Suzu as Administrator",
            ),
            Ok(None) => {}
            Err(e) => report.warn(
                "win-svc",
                format!("Cannot inspect Windows Service: {e}"),
                "check service manager permissions",
            ),
        }

        let prog_install =
            std::env::var_os("ProgramFiles").map(|d| PathBuf::from(d).join("Suzu\\suzu.exe"));
        let user_install = std::env::var_os("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join("Programs\\Suzu\\suzu.exe"));
        if let Some(path) = prog_install
            && path.is_file()
        {
            report.ok(
                "install",
                format!("system install present at {}", path.display()),
            );
        } else if let Some(path) = user_install
            && path.is_file()
        {
            report.ok(
                "install",
                format!("user install present at {}", path.display()),
            );
        } else {
            report.ok(
                "install",
                "running portable binary (run `suzu install --service` for a boot-time Windows Service)",
            );
        }
    }

    #[cfg(target_os = "macos")]
    {
        report.ok("serial", "macOS /dev/cu.* requires no extra serial group");
    }

    #[cfg(target_os = "freebsd")]
    {
        let groups_out = std::process::Command::new("id")
            .arg("-Gn")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if has_serial_group(&groups_out) {
            report.ok(
                "serial",
                format!("user groups include serial access ({})", groups_out.trim()),
            );
        } else {
            report.warn(
                "serial",
                format!(
                    "user not in dialer/uucp/wheel (groups: {})",
                    groups_out.trim()
                ),
                "run `suzu install` (or `doas pw groupmod dialer -m $USER`) and re-login",
            );
        }

        let rc_script = Path::new("/usr/local/etc/rc.d/suzu");
        if rc_script.exists() {
            report.ok("rc.d", format!("{} present", rc_script.display()));
        } else {
            report.warn(
                "rc.d",
                format!("{} not installed", rc_script.display()),
                "run `suzu install` to register the FreeBSD background service",
            );
        }
    }
}

fn exe_filename() -> &'static str {
    #[cfg(windows)]
    {
        "suzu.exe"
    }
    #[cfg(not(windows))]
    {
        "suzu"
    }
}

fn find_on_path(path_var: Option<&OsStr>, bin_name: &str) -> Option<PathBuf> {
    let path_var = path_var?;
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_linux_proc_comms() -> Vec<String> {
    let mut comms = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return comms;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(entry.path().join("comm")) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                comms.push(trimmed.to_string());
            }
        }
    }
    comms
}

#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn has_serial_group(groups_output: &str) -> bool {
    groups_output.split_whitespace().any(|g| {
        matches!(
            g,
            "root" | "suzu-hw" | "dialout" | "dialer" | "uucp" | "plugdev" | "wheel"
        )
    })
}

#[cfg(any(target_os = "linux", test))]
fn detect_serial_hijackers(comms: &[String]) -> Vec<String> {
    const SUSPECTS: &[&str] = &["ModemManager", "brltty", "garden-firefly"];
    let mut found = Vec::new();
    for suspect in SUSPECTS {
        if comms.iter().any(|c| c.eq_ignore_ascii_case(suspect)) {
            found.push((*suspect).to_string());
        }
    }
    found
}

#[cfg(any(target_os = "linux", test))]
fn filter_unmitigated_hijackers(hijackers: &[String], mm_ignored_by_udev: bool) -> Vec<String> {
    hijackers
        .iter()
        .filter(|h| !(mm_ignored_by_udev && h.eq_ignore_ascii_case("ModemManager")))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreachable_service_is_only_fatal_in_check_mode() {
        let mut report = Report::new();
        check_service("127.0.0.1:1", &|_, _| anyhow::bail!("offline"), &mut report);
        assert!(!report.is_healthy());
        let result = report.diagnosis();
        assert_eq!(result.exit_code(false), ExitCode::SUCCESS);
        assert_eq!(result.exit_code(true), ExitCode::FAILURE);
        let doc: serde_json::Value =
            serde_json::from_str(&serde_json::to_string_pretty(&result).unwrap()).unwrap();
        assert_eq!(doc["healthy"], false);
        assert_eq!(
            doc["summary"],
            serde_json::json!({"ok":0,"warn":1,"fail":0})
        );
        assert_eq!(doc["checks"][0]["level"], "warn");
        assert_eq!(doc["checks"][0]["area"], "service");
        assert!(doc["checks"][0]["hint"].is_string());
    }

    #[test]
    fn health_requires_service_success_and_no_failures() {
        let mut report = Report::new();
        report.ok("service", "running");
        report.warn("version", "different", "use matching builds");
        assert!(report.is_healthy());
        assert_eq!(report.diagnosis().exit_code(true), ExitCode::SUCCESS);
        let doc = serde_json::to_value(report.diagnosis()).unwrap();
        assert_eq!(doc["healthy"], true);
        assert!(doc["checks"][0].get("hint").is_none());
        report.fail("pack", "broken", "check files");
        let result = report.diagnosis();
        assert!(!result.healthy);
        for strict in [true, false] {
            assert_eq!(result.exit_code(strict), ExitCode::FAILURE);
        }
    }

    #[test]
    fn detects_a_different_service_version() {
        let mut report = Report::new();
        check_service(
            "127.0.0.1:7899",
            &|_, path| {
                Ok(match path {
                    "/api/v1/info" => r#"{"version":"0.5.0","serial_enabled":false}"#,
                    _ => "{}",
                }
                .into())
            },
            &mut report,
        );
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.area == "version" && c.level == Level::Warn)
        );
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.area == "serial" && c.level == Level::Ok)
        );
    }

    #[test]
    fn finds_binary_on_path_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let bin_path = dir.path().join("suzu.exe");
        std::fs::write(&bin_path, b"").unwrap();
        let joined = std::env::join_paths([dir.path()]).unwrap();
        assert_eq!(find_on_path(Some(&joined), "suzu.exe"), Some(bin_path));
        assert_eq!(find_on_path(Some(&joined), "missing.exe"), None);
    }

    #[test]
    fn detects_serial_groups_and_hijackers() {
        assert!(has_serial_group("stone sudo suzu-hw"));
        assert!(has_serial_group("test uucp video"));
        assert!(!has_serial_group("guest audio video"));

        let comms = vec![
            "systemd".into(),
            "sshd".into(),
            "ModemManager".into(),
            "garden-firefly".into(),
        ];
        assert_eq!(
            detect_serial_hijackers(&comms),
            vec!["ModemManager".to_string(), "garden-firefly".to_string()]
        );
        assert_eq!(
            filter_unmitigated_hijackers(&detect_serial_hijackers(&comms), true),
            vec!["garden-firefly".to_string()]
        );
        assert!(filter_unmitigated_hijackers(&["ModemManager".to_string()], true).is_empty());
        assert!(detect_serial_hijackers(&["systemd".into(), "suzu".into()]).is_empty());
    }
}
