//! `suzu install` — friendly, transparent, OS-aware host setup & uninstall.
//!
//! Explains what the host OS needs before touching anything, asks before
//! elevating via `sudo` on Linux, and requires zero admin rights on Windows
//! and macOS. All OS configuration templates live right inside the binary so
//! `suzu install` works identically whether Suzu came from Homebrew, npm,
//! Cargo, or a release tarball.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

/// udev rules granting non-root access to supported Suzu USB displays and
/// telling ModemManager not to probe them. Never grants world-write (`0666`).
#[cfg(any(target_os = "linux", test))]
pub const UDEV_RULES: &str = "\
# Supported Suzu companion display serial/USB ports. Never grant world-write access.
SUBSYSTEM==\"tty\", ATTRS{idVendor}==\"1a86\", ATTRS{idProduct}==\"7523\", GROUP=\"suzu-hw\", MODE=\"0660\", TAG+=\"uaccess\", ENV{ID_MM_DEVICE_IGNORE}=\"1\"
SUBSYSTEM==\"tty\", ATTRS{idVendor}==\"1a86\", ATTRS{idProduct}==\"55d4\", GROUP=\"suzu-hw\", MODE=\"0660\", TAG+=\"uaccess\", ENV{ID_MM_DEVICE_IGNORE}=\"1\"
SUBSYSTEM==\"tty\", ATTRS{idVendor}==\"10c4\", ATTRS{idProduct}==\"ea60\", GROUP=\"suzu-hw\", MODE=\"0660\", TAG+=\"uaccess\", ENV{ID_MM_DEVICE_IGNORE}=\"1\"
SUBSYSTEM==\"tty\", ATTRS{idVendor}==\"2e8a\", GROUP=\"suzu-hw\", MODE=\"0660\", TAG+=\"uaccess\", ENV{ID_MM_DEVICE_IGNORE}=\"1\"
SUBSYSTEM==\"tty\", ATTRS{idVendor}==\"239a\", GROUP=\"suzu-hw\", MODE=\"0660\", TAG+=\"uaccess\", ENV{ID_MM_DEVICE_IGNORE}=\"1\"
";

/// Template systemd unit — `%i` is the target user, `suzu.toml` lives inside
/// systemd's writable `StateDirectory=suzu/%i` so `ProtectSystem=full` works.
#[cfg(any(target_os = "linux", test))]
pub const SYSTEMD_UNIT_TEMPLATE: &str = "\
[Unit]
Description=Suzu Presence Display Service (user %i)
Documentation=https://github.com/sylin-org/suzu
After=systemd-udevd.service local-fs.target

[Service]
Type=simple
User=%i
SupplementaryGroups=suzu-hw
ExecStart=/usr/local/bin/suzu serve --config /var/lib/suzu/%i/suzu.toml
Restart=on-failure
RestartSec=2s
TimeoutStopSec=10s
KillSignal=SIGINT
StandardInput=null
StateDirectory=suzu/%i
StateDirectoryMode=0750
UMask=0077

# Loopback-only HTTP, udev discovery, and supported serial ports.
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=full
ProtectHome=read-only
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictSUIDSGID=true
LockPersonality=true
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK

[Install]
WantedBy=multi-user.target
";

/// Render the OpenRC init script for Alpine / Gentoo / Devuan hosts.
#[cfg(any(target_os = "linux", test))]
pub fn render_openrc_script(target_user: &str) -> String {
    format!(
        "\
#!/sbin/openrc-run

name=\"suzu\"
description=\"Suzu Presence Display Service\"
command=\"${{SUZU_BIN:-/usr/local/bin/suzu}}\"
command_args=\"serve --config ${{SUZU_CONFIG:-/var/lib/suzu/suzu.toml}}\"
command_user=\"${{SUZU_USER:-{target_user}}}:${{SUZU_GROUP:-suzu-hw}}\"
command_background=\"yes\"
pidfile=\"/run/${{RC_SVCNAME}}.pid\"
stopsig=\"SIGINT\"
retry=\"SIGINT/10/SIGTERM/5\"
output_log=\"/var/log/suzu/serve.log\"
error_log=\"/var/log/suzu/serve.err.log\"
umask 0077

depend() {{
\tafter localmount
\tuse udev-postmount udev-settle
}}

start_pre() {{
\tcheckpath --directory --owner \"${{command_user}}\" --mode 0750 /var/log/suzu
\tcheckpath --directory --owner \"${{command_user}}\" --mode 0750 /var/lib/suzu
}}
"
    )
}

/// Render the runit `/etc/sv/suzu/run` script for Void Linux / Artix hosts.
#[cfg(any(target_os = "linux", test))]
pub fn render_runit_run_script(target_user: &str, has_dialout: bool, has_uucp: bool) -> String {
    if target_user == "root" {
        return "\
#!/bin/sh
exec 2>&1
mkdir -p /var/lib/suzu
exec /usr/local/bin/suzu serve --config /var/lib/suzu/suzu.toml
"
        .to_string();
    }

    let mut groups = vec!["suzu-hw"];
    if has_dialout {
        groups.push("dialout");
    }
    if has_uucp {
        groups.push("uucp");
    }
    let chpst_spec = format!("{target_user}:{}", groups.join(":"));

    format!(
        "\
#!/bin/sh
exec 2>&1
mkdir -p /var/lib/suzu
chown {target_user}:suzu-hw /var/lib/suzu 2>/dev/null || chown {target_user} /var/lib/suzu 2>/dev/null || true
chmod 0750 /var/lib/suzu 2>/dev/null || true
if command -v chpst >/dev/null 2>&1; then
    exec chpst -u {chpst_spec} /usr/local/bin/suzu serve --config /var/lib/suzu/suzu.toml
fi
exec /usr/local/bin/suzu serve --config /var/lib/suzu/suzu.toml
"
    )
}

/// Render the runit `/etc/sv/suzu/log/run` script using `svlogd`.
#[cfg(any(target_os = "linux", test))]
pub fn render_runit_log_script() -> String {
    "\
#!/bin/sh
mkdir -p /var/log/suzu
exec svlogd -tt /var/log/suzu
"
    .to_string()
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct InstallOptions {
    pub yes: bool,
    pub dry_run: bool,
    pub uninstall: bool,
    pub user: Option<String>,
    pub no_service: bool,
    pub service: bool,
    pub auto_start: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum LinuxInit {
    Systemd,
    OpenRc,
    Runit,
    None,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct LinuxEnv {
    distro_name: String,
    is_ostree: bool,
    selinux_enforcing: bool,
    has_restorecon: bool,
    init: LinuxInit,
    is_root: bool,
    target_user: String,
    current_exe: PathBuf,
}

pub fn run(opts: InstallOptions) -> Result<ExitCode> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut out = io::stdout();

    #[cfg(target_os = "linux")]
    {
        run_linux(&opts, &mut reader, &mut out)
    }

    #[cfg(windows)]
    {
        run_windows(&opts, &mut reader, &mut out)
    }

    #[cfg(target_os = "macos")]
    {
        run_macos(&opts, &mut reader, &mut out)
    }

    #[cfg(target_os = "freebsd")]
    {
        run_freebsd(&opts, &mut reader, &mut out)
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        windows,
        target_os = "macos"
    )))]
    {
        let _ = (&opts, &mut reader);
        writeln!(
            out,
            "Suzu has no automated host installer for this OS yet. Run `suzu serve` directly."
        )?;
        Ok(ExitCode::SUCCESS)
    }
}

/// Parse `PRETTY_NAME` (or `NAME`) out of `/etc/os-release` text.
#[cfg(any(target_os = "linux", test))]
fn parse_os_release_name(contents: &str) -> Option<String> {
    let mut fallback = None;
    for line in contents.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("PRETTY_NAME=") {
            let clean = val.trim().trim_matches('"').trim_matches('\'');
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        } else if let Some(val) = trimmed.strip_prefix("NAME=") {
            let clean = val.trim().trim_matches('"').trim_matches('\'');
            if !clean.is_empty() {
                fallback = Some(clean.to_string());
            }
        }
    }
    fallback
}

/// Build the `sudo`/`doas` argument vector for re-invoking `suzu install` as root.
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn build_sudo_args(exe: &Path, target_user: &str, opts: &InstallOptions) -> Vec<String> {
    let mut args = vec![
        exe.display().to_string(),
        "install".to_string(),
        "--user".to_string(),
        target_user.to_string(),
        "--yes".to_string(),
    ];
    if opts.no_service {
        args.push("--no-service".to_string());
    }
    if opts.uninstall {
        args.push("--uninstall".to_string());
    }
    args
}

/// Render a human-friendly Linux install/uninstall plan before touching anything.
#[cfg(any(target_os = "linux", test))]
fn format_linux_plan(env: &LinuxEnv, opts: &InstallOptions) -> String {
    let mut lines = Vec::new();
    if opts.uninstall {
        lines.push(format!(
            "Hey! On {}, uninstalling Suzu will remove its system files:",
            env.distro_name
        ));
        match env.init {
            LinuxInit::Systemd => lines.push(format!(
                "  1. Stop & disable systemd service `suzu@{}.service` and remove /etc/systemd/system/suzu@.service",
                env.target_user
            )),
            LinuxInit::OpenRc => lines.push(
                "  1. Stop & remove OpenRC service `/etc/init.d/suzu`".to_string(),
            ),
            LinuxInit::Runit => lines.push(
                "  1. Stop & remove runit service `/var/service/suzu` and `/etc/sv/suzu`".to_string(),
            ),
            LinuxInit::None => {}
        }
        lines.push("  2. Remove udev rules at /etc/udev/rules.d/60-suzu.rules".to_string());
        lines.push("  3. Remove /usr/local/bin/suzu (if installed there)".to_string());
    } else {
        let mut os_note = env.distro_name.clone();
        let mut flags = Vec::new();
        if env.is_ostree {
            flags.push("immutable/OSTree");
        }
        if env.selinux_enforcing {
            flags.push("SELinux Enforcing");
        }
        if !flags.is_empty() {
            os_note.push_str(&format!(" ({})", flags.join(", ")));
        }

        lines.push(format!(
            "Hey! On {os_note}, Suzu needs a few system-level pieces so USB displays work without root and stay live in the background:"
        ));

        let mut step = 1usize;
        let selinux_suffix = if env.selinux_enforcing || env.has_restorecon {
            " and relabel with SELinux `restorecon`"
        } else {
            ""
        };
        if env.current_exe == Path::new("/usr/local/bin/suzu") {
            lines.push(format!(
                "  {step}. Keep /usr/local/bin/suzu in place{selinux_suffix}"
            ));
        } else {
            lines.push(format!(
                "  {step}. Install binary to /usr/local/bin/suzu (from {}){selinux_suffix}",
                env.current_exe.display()
            ));
        }
        step += 1;

        lines.push(format!(
            "  {step}. Create the `suzu-hw` group and add `{}` to serial access groups (`suzu-hw`, `dialout`/`uucp`)",
            env.target_user
        ));
        step += 1;

        lines.push(format!(
            "  {step}. Install udev rules at /etc/udev/rules.d/60-suzu.rules (grants non-root USB access and keeps ModemManager off Suzu ports)"
        ));
        step += 1;

        if !opts.no_service {
            match env.init {
                LinuxInit::Systemd => {
                    lines.push(format!(
                        "  {step}. Install & enable `suzu@{}.service` (loopback 127.0.0.1:7899, config in /var/lib/suzu/{}/suzu.toml)",
                        env.target_user, env.target_user
                    ));
                }
                LinuxInit::OpenRc => {
                    lines.push(format!(
                        "  {step}. Install & enable OpenRC service `/etc/init.d/suzu`"
                    ));
                }
                LinuxInit::Runit => {
                    lines.push(format!(
                        "  {step}. Install & enable runit service `/etc/sv/suzu` -> `/var/service/suzu`"
                    ));
                }
                LinuxInit::None => {
                    lines.push(format!(
                        "  {step}. No systemd/OpenRC/runit detected — skip service install (run `suzu serve` manually)"
                    ));
                }
            }
        }
    }
    lines.join("\n")
}

/// Render the macOS user LaunchAgent plist.
#[cfg(any(target_os = "macos", test))]
fn render_macos_plist(exe: &Path, log_dir: &Path) -> String {
    let exe_str = exe.display();
    let stdout_log = log_dir.join("suzu.log");
    let stderr_log = log_dir.join("suzu.err.log");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>org.sylin.suzu</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe_str}</string>
    <string>serve</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        stdout_log.display(),
        stderr_log.display()
    )
}

#[allow(dead_code)]
fn prompt_yes_no(
    prompt: &str,
    default_yes: bool,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<bool> {
    let suffix = if default_yes { "[Y/n]" } else { "[y/N]" };
    write!(out, "{prompt} {suffix}: ")?;
    out.flush()?;
    let mut line = String::new();
    stdin.read_line(&mut line)?;
    let trimmed = line.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(default_yes);
    }
    Ok(matches!(trimmed.as_str(), "y" | "yes"))
}

// ============================================================================
// Linux implementation
// ============================================================================

#[cfg(target_os = "linux")]
fn inspect_linux_env(opts: &InstallOptions) -> Result<LinuxEnv> {
    let distro_name = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| parse_os_release_name(&s))
        .unwrap_or_else(|| "Linux".to_string());

    let is_ostree = Path::new("/run/ostree-booted").exists();
    let selinux_enforcing = command_stdout("getenforce", &[])
        .map(|s| s.trim().eq_ignore_ascii_case("enforcing"))
        .unwrap_or(false);
    let has_restorecon = command_exists("restorecon");

    let init = if command_exists("systemctl") && Path::new("/run/systemd/system").is_dir() {
        LinuxInit::Systemd
    } else if command_exists("rc-service") {
        LinuxInit::OpenRc
    } else if command_exists("sv")
        && Path::new("/etc/sv").is_dir()
        && Path::new("/var/service").is_dir()
    {
        LinuxInit::Runit
    } else {
        LinuxInit::None
    };

    let is_root = command_stdout("id", &["-u"])
        .map(|s| s.trim() == "0")
        .unwrap_or(false);

    let target_user = opts
        .user
        .clone()
        .or_else(|| std::env::var("SUDO_USER").ok().filter(|s| !s.is_empty()))
        .or_else(|| command_stdout("id", &["-un"]).map(|s| s.trim().to_string()))
        .or_else(|| std::env::var("USER").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "root".to_string());

    let current_exe =
        std::env::current_exe().context("could not resolve current executable path")?;

    Ok(LinuxEnv {
        distro_name,
        is_ostree,
        selinux_enforcing,
        has_restorecon,
        init,
        is_root,
        target_user,
        current_exe,
    })
}

#[cfg(target_os = "linux")]
fn run_linux(
    opts: &InstallOptions,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    let env = inspect_linux_env(opts)?;
    if !(env.is_root && opts.yes && !opts.dry_run) {
        writeln!(out, "{}", format_linux_plan(&env, opts))?;
        writeln!(out)?;
    }

    if !env.is_root {
        let sudo_args = build_sudo_args(&env.current_exe, &env.target_user, opts);
        let elevator = if command_exists("sudo") {
            Some("sudo")
        } else if command_exists("doas") {
            Some("doas")
        } else {
            None
        };
        let cmd_preview = match elevator {
            Some(bin) => format!("{bin} {}", shell_join(&sudo_args)),
            None => shell_join(&sudo_args),
        };

        if opts.dry_run {
            writeln!(out, "Dry run — nothing changed.")?;
            writeln!(out, "To apply, run:\n  {cmd_preview}")?;
            return Ok(ExitCode::SUCCESS);
        }

        let Some(elevator) = elevator else {
            writeln!(
                out,
                "Neither `sudo` nor `doas` is installed. Re-run this command as root:\n  {cmd_preview}"
            )?;
            return Ok(ExitCode::FAILURE);
        };

        writeln!(
            out,
            "If you let me elevate via {elevator}, I can set this up for you right now."
        )?;
        let proceed = if opts.yes {
            true
        } else {
            prompt_yes_no(&format!("Run with {elevator} now?"), true, stdin, out)?
        };
        if !proceed {
            writeln!(out, "No changes made. Whenever you're ready, run:")?;
            writeln!(out, "  {cmd_preview}")?;
            return Ok(ExitCode::SUCCESS);
        }

        let status = std::process::Command::new(elevator)
            .args(&sudo_args)
            .status()
            .with_context(|| format!("failed to invoke {elevator}"))?;
        return Ok(ExitCode::from(
            status.code().unwrap_or(1).clamp(0, 255) as u8
        ));
    }

    if opts.dry_run {
        writeln!(out, "Dry run — nothing changed.")?;
        return Ok(ExitCode::SUCCESS);
    }

    if !opts.yes {
        let verb = if opts.uninstall {
            "Remove Suzu from this machine?"
        } else {
            "Apply these changes now?"
        };
        if !prompt_yes_no(verb, true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }
    }

    if opts.uninstall {
        execute_linux_uninstall(&env, out)?;
    } else {
        execute_linux_install(&env, opts, out)?;
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(target_os = "linux")]
fn execute_linux_install(env: &LinuxEnv, opts: &InstallOptions, out: &mut dyn Write) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let bin_dest = Path::new("/usr/local/bin/suzu");
    let udev_dest = Path::new("/etc/udev/rules.d/60-suzu.rules");
    let systemd_dest = Path::new("/etc/systemd/system/suzu@.service");
    let openrc_dest = Path::new("/etc/init.d/suzu");
    let unit_name = format!("suzu@{}.service", env.target_user);

    // 1. Stop running service before replacing binary
    match env.init {
        LinuxInit::Systemd => {
            let _ = run_cmd_quiet("systemctl", &["stop", &unit_name]);
        }
        LinuxInit::OpenRc => {
            let _ = run_cmd_quiet("rc-service", &["suzu", "stop"]);
        }
        LinuxInit::Runit => {
            let _ = run_cmd_quiet("sv", &["down", "suzu"]);
        }
        LinuxInit::None => {}
    }

    // 2. Ensure suzu-hw group and serial group memberships
    if command_exists("groupadd") {
        let _ = run_cmd_quiet("groupadd", &["--system", "suzu-hw"]);
    } else if command_exists("addgroup") {
        let _ = run_cmd_quiet("addgroup", &["-S", "suzu-hw"]);
    }

    if env.target_user != "root" {
        if command_exists("usermod") {
            let _ = run_cmd_quiet("usermod", &["-aG", "suzu-hw", &env.target_user]);
            if group_exists("dialout") {
                let _ = run_cmd_quiet("usermod", &["-aG", "dialout", &env.target_user]);
            }
            if group_exists("uucp") {
                let _ = run_cmd_quiet("usermod", &["-aG", "uucp", &env.target_user]);
            }
        } else if command_exists("addgroup") {
            let _ = run_cmd_quiet("addgroup", &[&env.target_user, "suzu-hw"]);
            if group_exists("dialout") {
                let _ = run_cmd_quiet("addgroup", &[&env.target_user, "dialout"]);
            }
        }
    }

    // 3. Install binary to /usr/local/bin/suzu (atomic temp + rename so systemd/SELinux gets bin_t)
    if let Some(parent) = bin_dest.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let same_file = std::fs::canonicalize(&env.current_exe).ok()
        == std::fs::canonicalize(bin_dest).ok()
        && bin_dest.is_file();
    if !same_file {
        let tmp_dest = bin_dest.with_extension("new");
        std::fs::copy(&env.current_exe, &tmp_dest).with_context(|| {
            format!(
                "failed to copy {} to {}",
                env.current_exe.display(),
                tmp_dest.display()
            )
        })?;
        std::fs::set_permissions(&tmp_dest, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&tmp_dest, bin_dest)
            .with_context(|| format!("failed to install {}", bin_dest.display()))?;
        writeln!(out, "==> Installed {}", bin_dest.display())?;
    } else {
        std::fs::set_permissions(bin_dest, std::fs::Permissions::from_mode(0o755))?;
        writeln!(out, "==> Verified {}", bin_dest.display())?;
    }

    if env.has_restorecon {
        let _ = run_cmd_quiet("restorecon", &["-v", "/usr/local/bin/suzu"]);
    }

    // 4. Write udev rules and reload
    if let Some(parent) = udev_dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(udev_dest, UDEV_RULES)
        .with_context(|| format!("failed to write {}", udev_dest.display()))?;
    std::fs::set_permissions(udev_dest, std::fs::Permissions::from_mode(0o644))?;
    writeln!(out, "==> Installed {}", udev_dest.display())?;

    if command_exists("udevadm") {
        let _ = run_cmd_quiet("udevadm", &["control", "--reload-rules"]);
        let _ = run_cmd_quiet("udevadm", &["trigger", "--subsystem-match=tty"]);
    }

    // 5. Install and enable background service
    if !opts.no_service {
        match env.init {
            LinuxInit::Systemd => {
                std::fs::write(systemd_dest, SYSTEMD_UNIT_TEMPLATE)
                    .with_context(|| format!("failed to write {}", systemd_dest.display()))?;
                std::fs::set_permissions(systemd_dest, std::fs::Permissions::from_mode(0o644))?;
                run_cmd_checked("systemctl", &["daemon-reload"])?;
                run_cmd_checked("systemctl", &["enable", "--now", &unit_name])?;
                let active = command_stdout("systemctl", &["is-active", &unit_name])
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|| "started".to_string());
                writeln!(out, "==> Service {unit_name}: {active}")?;
            }
            LinuxInit::OpenRc => {
                let script = render_openrc_script(&env.target_user);
                std::fs::write(openrc_dest, script)
                    .with_context(|| format!("failed to write {}", openrc_dest.display()))?;
                std::fs::set_permissions(openrc_dest, std::fs::Permissions::from_mode(0o755))?;
                run_cmd_checked("rc-update", &["add", "suzu", "default"])?;
                run_cmd_checked("rc-service", &["suzu", "start"])?;
                writeln!(out, "==> OpenRC service suzu started")?;
            }
            LinuxInit::Runit => {
                let sv_dir = Path::new("/etc/sv/suzu");
                let log_dir = sv_dir.join("log");
                std::fs::create_dir_all(&log_dir)
                    .with_context(|| format!("failed to create {}", log_dir.display()))?;
                let run_script = render_runit_run_script(
                    &env.target_user,
                    group_exists("dialout"),
                    group_exists("uucp"),
                );
                let run_path = sv_dir.join("run");
                std::fs::write(&run_path, run_script)
                    .with_context(|| format!("failed to write {}", run_path.display()))?;
                std::fs::set_permissions(&run_path, std::fs::Permissions::from_mode(0o755))?;

                let log_run_path = log_dir.join("run");
                std::fs::write(&log_run_path, render_runit_log_script())
                    .with_context(|| format!("failed to write {}", log_run_path.display()))?;
                std::fs::set_permissions(&log_run_path, std::fs::Permissions::from_mode(0o755))?;

                let link_path = Path::new("/var/service/suzu");
                if link_path.symlink_metadata().is_err() {
                    std::os::unix::fs::symlink(sv_dir, link_path).with_context(|| {
                        format!(
                            "failed to symlink {} -> {}",
                            link_path.display(),
                            sv_dir.display()
                        )
                    })?;
                    writeln!(
                        out,
                        "==> Enabled runit service /var/service/suzu (runsvdir starts it within 5s)"
                    )?;
                } else {
                    let _ = run_cmd_quiet("sv", &["up", "suzu"]);
                    writeln!(out, "==> runit service suzu started")?;
                }
            }
            LinuxInit::None => {
                writeln!(
                    out,
                    "==> No systemd, OpenRC, or runit detected; start manually with `suzu serve`"
                )?;
            }
        }
    }

    writeln!(out)?;
    writeln!(
        out,
        "All set! Next steps:\n  suzu doctor   — verify service & permissions\n  suzu launch   — open the web dashboard (http://127.0.0.1:7899/app/)\n  suzu setup    — flash a newly plugged-in USB display\n  suzu pulse    — open the terminal display"
    )?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn execute_linux_uninstall(env: &LinuxEnv, out: &mut dyn Write) -> Result<()> {
    let unit_name = format!("suzu@{}.service", env.target_user);
    match env.init {
        LinuxInit::Systemd => {
            let _ = run_cmd_quiet("systemctl", &["disable", "--now", &unit_name]);
            let _ = std::fs::remove_file("/etc/systemd/system/suzu@.service");
            let _ = run_cmd_quiet("systemctl", &["daemon-reload"]);
        }
        LinuxInit::OpenRc => {
            let _ = run_cmd_quiet("rc-service", &["suzu", "stop"]);
            let _ = run_cmd_quiet("rc-update", &["del", "suzu", "default"]);
            let _ = std::fs::remove_file("/etc/init.d/suzu");
        }
        LinuxInit::Runit => {
            let _ = run_cmd_quiet("sv", &["down", "suzu"]);
            let _ = std::fs::remove_file("/var/service/suzu");
            let _ = std::fs::remove_dir_all("/etc/sv/suzu");
        }
        LinuxInit::None => {}
    }
    let _ = std::fs::remove_file("/etc/udev/rules.d/60-suzu.rules");
    if command_exists("udevadm") {
        let _ = run_cmd_quiet("udevadm", &["control", "--reload-rules"]);
    }
    if Path::new("/usr/local/bin/suzu").exists() {
        let _ = std::fs::remove_file("/usr/local/bin/suzu");
    }
    writeln!(out, "==> Suzu uninstalled cleanly.")?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn command_exists(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn command_stdout(bin: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(bin).args(args).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn group_exists(name: &str) -> bool {
    std::process::Command::new("getent")
        .args(["group", name])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn run_cmd_quiet(bin: &str, args: &[&str]) -> bool {
    std::process::Command::new(bin)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn run_cmd_checked(bin: &str, args: &[&str]) -> Result<()> {
    let status = std::process::Command::new(bin)
        .args(args)
        .status()
        .with_context(|| format!("failed to run `{bin} {}`", args.join(" ")))?;
    if !status.success() {
        bail!("`{bin} {}` exited with {status}", args.join(" "));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn shell_join(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | ':' | '=')
            }) {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ============================================================================
// Windows implementation
// ============================================================================

#[cfg(windows)]
const WIN_SERVICE_NAME: &str = "Suzu";

#[cfg(windows)]
fn windows_user_install_paths() -> Result<(PathBuf, PathBuf, PathBuf)> {
    let local_app_data =
        std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA environment variable is not set")?;
    let app_data =
        std::env::var_os("APPDATA").context("APPDATA environment variable is not set")?;

    let install_dir = PathBuf::from(local_app_data).join("Programs").join("Suzu");
    let target_exe = install_dir.join("suzu.exe");
    let shortcut = PathBuf::from(app_data)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Suzu Dashboard.lnk");
    Ok((install_dir, target_exe, shortcut))
}

#[cfg(windows)]
fn windows_service_install_paths() -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let prog_files = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let prog_data = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));

    let install_dir = prog_files.join("Suzu");
    let target_exe = install_dir.join("suzu.exe");
    let config_path = prog_data.join("Suzu").join("suzu.toml");
    let shortcut = prog_data
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Suzu Dashboard.lnk");
    (install_dir, target_exe, config_path, shortcut)
}

#[cfg(any(windows, test))]
pub(crate) fn windows_service_bin_path(exe: &Path, config: &Path) -> String {
    format!(
        "\"{}\" serve --service --config \"{}\"",
        exe.display(),
        config.display()
    )
}

#[cfg(any(windows, test))]
pub(crate) fn parse_sc_query_state(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("STATE") {
            let after_colon = rest.split_once(':')?.1.trim();
            // Format: "4  RUNNING" -> take the last whitespace-delimited token
            if let Some(state) = after_colon.split_whitespace().last() {
                return Some(state.to_string());
            }
        }
    }
    None
}

#[cfg(windows)]
fn windows_is_elevated() -> bool {
    std::process::Command::new("net.exe")
        .arg("session")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(windows)]
fn windows_query_service_state(name: &str) -> Option<String> {
    let out = std::process::Command::new("sc.exe")
        .args(["query", name])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_sc_query_state(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(windows)]
fn windows_stop_service_and_wait(name: &str) {
    let _ = std::process::Command::new("sc.exe")
        .args(["stop", name])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    for _ in 0..25 {
        match windows_query_service_state(name).as_deref() {
            Some("STOPPED") | None => return,
            _ => std::thread::sleep(std::time::Duration::from_millis(200)),
        }
    }
}

#[cfg(windows)]
fn windows_reexec_elevated(current_exe: &Path, args: &[&str]) -> Result<ExitCode> {
    let exe_ps = ps_single_quote(&current_exe.display().to_string());
    let arg_list = args
        .iter()
        .map(|a| ps_single_quote(a))
        .collect::<Vec<_>>()
        .join(", ");
    let script = format!(
        "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath {exe_ps} -ArgumentList @({arg_list}) -Verb RunAs -PassThru -Wait; exit $p.ExitCode"
    );
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &script])
        .status()
        .context("failed to request Administrator elevation via UAC")?;
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(windows)]
fn run_windows(
    opts: &InstallOptions,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    let current_exe =
        std::env::current_exe().context("could not resolve current executable path")?;
    let (user_dir, user_exe, user_shortcut) = windows_user_install_paths()?;
    let (svc_dir, svc_exe, svc_config, svc_shortcut) = windows_service_install_paths();

    if opts.uninstall {
        let svc_present = windows_query_service_state(WIN_SERVICE_NAME).is_some()
            || svc_exe.is_file()
            || svc_shortcut.is_file();
        let elevated = windows_is_elevated();

        writeln!(out, "Hey! Uninstalling Suzu on Windows:")?;
        if svc_present {
            writeln!(
                out,
                "  1. Stop & remove Windows Service `{WIN_SERVICE_NAME}` (requires Administrator)"
            )?;
            writeln!(
                out,
                "  2. Remove {} from System PATH and delete {}",
                svc_dir.display(),
                svc_exe.display()
            )?;
            writeln!(
                out,
                "  3. Remove Start Menu shortcut {} (keeps {})",
                svc_shortcut.display(),
                svc_config.display()
            )?;
        }
        writeln!(out, "  - Remove legacy login task `SuzuServe` (if present)")?;
        writeln!(
            out,
            "  - Remove per-user Start Menu shortcut, User PATH entry, and {}",
            user_exe.display()
        )?;
        writeln!(out)?;

        if opts.dry_run {
            writeln!(out, "Dry run — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }
        if svc_present && !elevated {
            if !opts.yes
                && prompt_yes_no(
                    "Administrator rights are needed to remove the Windows Service. Elevate via UAC now?",
                    true,
                    stdin,
                    out,
                )?
            {
                return windows_reexec_elevated(&current_exe, &["install", "--uninstall", "--yes"]);
            }
            writeln!(
                out,
                "Run this in an Administrator PowerShell to remove the Windows Service:\n  \"{}\" install --uninstall --yes",
                current_exe.display()
            )?;
            return Ok(ExitCode::FAILURE);
        }
        if !opts.yes && !prompt_yes_no("Proceed with uninstall?", true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }

        if svc_present && elevated {
            windows_stop_service_and_wait(WIN_SERVICE_NAME);
            let _ = std::process::Command::new("sc.exe")
                .args(["delete", WIN_SERVICE_NAME])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            let _ = std::fs::remove_file(&svc_shortcut);
            let _ = windows_update_path(&svc_dir, "Machine", false);
            if std::fs::canonicalize(&current_exe).ok() != std::fs::canonicalize(&svc_exe).ok() {
                let _ = std::fs::remove_file(&svc_exe);
                let _ = std::fs::remove_dir(&svc_dir);
            }
            writeln!(out, "==> Removed Windows Service `{WIN_SERVICE_NAME}`")?;
        }

        let _ = std::process::Command::new("schtasks.exe")
            .args(["/Delete", "/TN", "SuzuServe", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let _ = std::fs::remove_file(&user_shortcut);
        let _ = windows_update_path(&user_dir, "User", false);
        if std::fs::canonicalize(&current_exe).ok() != std::fs::canonicalize(&user_exe).ok() {
            let _ = std::fs::remove_file(&user_exe);
            let _ = std::fs::remove_dir(&user_dir);
        }
        writeln!(out, "==> Suzu uninstalled cleanly.")?;
        return Ok(ExitCode::SUCCESS);
    }

    let want_service = if opts.service || opts.auto_start {
        true
    } else if opts.yes || opts.no_service {
        false
    } else {
        prompt_yes_no(
            "Install Suzu as a Windows background service (starts at boot, survives restarts; requires Administrator)?",
            true,
            stdin,
            out,
        )?
    };

    if want_service {
        let same_exe = std::fs::canonicalize(&current_exe).ok()
            == std::fs::canonicalize(&svc_exe).ok()
            && svc_exe.is_file();
        let elevated = windows_is_elevated();

        writeln!(
            out,
            "Hey! Installing Suzu as a native Windows Service (runs at boot, zero console window):"
        )?;
        if same_exe {
            writeln!(out, "  1. Keep {}", svc_exe.display())?;
        } else {
            writeln!(out, "  1. Install binary to {}", svc_exe.display())?;
        }
        writeln!(
            out,
            "  2. Add {} to System PATH (and notify open apps)",
            svc_dir.display()
        )?;
        writeln!(
            out,
            "  3. Store persistent settings in {}",
            svc_config.display()
        )?;
        writeln!(
            out,
            "  4. Create Start Menu shortcut \"Suzu Dashboard\" (`suzu launch`)"
        )?;
        writeln!(
            out,
            "  5. Register & start Windows Service `{WIN_SERVICE_NAME}` (auto-start at boot, auto-restart on failure)"
        )?;
        writeln!(out)?;

        if opts.dry_run {
            writeln!(out, "Dry run — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }

        if !elevated {
            if !opts.yes {
                if prompt_yes_no(
                    "If you let me elevate via Administrator UAC, I can set this up right now. Elevate now?",
                    true,
                    stdin,
                    out,
                )? {
                    return windows_reexec_elevated(
                        &current_exe,
                        &["install", "--service", "--yes"],
                    );
                }
                writeln!(out, "Aborted — nothing changed.")?;
                return Ok(ExitCode::SUCCESS);
            }
            writeln!(
                out,
                "Administrator rights are required to register the `{WIN_SERVICE_NAME}` Windows Service.\nRun this in an Administrator PowerShell:\n  & \"{}\" install --service --yes",
                current_exe.display()
            )?;
            return Ok(ExitCode::FAILURE);
        }

        if !opts.yes && !prompt_yes_no("Proceed with Windows Service install?", true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }

        // Stop existing service before replacing the binary so Windows does not reject with ERROR_SHARING_VIOLATION.
        if windows_query_service_state(WIN_SERVICE_NAME).is_some() {
            windows_stop_service_and_wait(WIN_SERVICE_NAME);
        }
        // Remove any legacy scheduled task so two daemons never fight over 127.0.0.1:7899.
        let _ = std::process::Command::new("schtasks.exe")
            .args(["/Delete", "/TN", "SuzuServe", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();

        std::fs::create_dir_all(&svc_dir)
            .with_context(|| format!("failed to create {}", svc_dir.display()))?;
        if !same_exe {
            std::fs::copy(&current_exe, &svc_exe).with_context(|| {
                format!(
                    "failed to copy {} to {} (stop any running `suzu serve` first if locked)",
                    current_exe.display(),
                    svc_exe.display()
                )
            })?;
            writeln!(out, "==> Installed {}", svc_exe.display())?;
        }

        if let Some(cfg_parent) = svc_config.parent() {
            std::fs::create_dir_all(cfg_parent)
                .with_context(|| format!("failed to create {}", cfg_parent.display()))?;
        }
        if !svc_config.exists()
            && let Some(user_cfg) = suzu::config::Config::default_path()
            && user_cfg.is_file()
            && std::fs::copy(&user_cfg, &svc_config).is_ok()
        {
            writeln!(
                out,
                "==> Migrated saved preferences from {} to {}",
                user_cfg.display(),
                svc_config.display()
            )?;
        }

        windows_update_path(&svc_dir, "Machine", true)?;
        writeln!(out, "==> Updated System PATH")?;

        windows_create_shortcut(&svc_exe, &svc_shortcut)?;
        writeln!(out, "==> Created Start Menu shortcut: Suzu Dashboard")?;

        let bin_path = windows_service_bin_path(&svc_exe, &svc_config);
        let existed = windows_query_service_state(WIN_SERVICE_NAME).is_some();
        let sc_verb = if existed { "config" } else { "create" };
        let status = std::process::Command::new("sc.exe")
            .args([
                sc_verb,
                WIN_SERVICE_NAME,
                "binPath=",
                &bin_path,
                "start=",
                "auto",
                "DisplayName=",
                "Suzu Presence Display Service",
            ])
            .status()
            .with_context(|| format!("failed to run sc.exe {sc_verb} {WIN_SERVICE_NAME}"))?;
        if !status.success() {
            bail!("sc.exe {sc_verb} {WIN_SERVICE_NAME} failed with {status}");
        }

        let _ = std::process::Command::new("sc.exe")
            .args([
                "description",
                WIN_SERVICE_NAME,
                "Tiny, offline, loopback-only presence display service for USB displays and terminals.",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let _ = std::process::Command::new("sc.exe")
            .args([
                "failure",
                WIN_SERVICE_NAME,
                "reset=",
                "86400",
                "actions=",
                "restart/5000/restart/5000/restart/10000",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();

        let start_status = std::process::Command::new("sc.exe")
            .args(["start", WIN_SERVICE_NAME])
            .status()
            .context("failed to start Suzu Windows Service")?;
        if !start_status.success() {
            bail!("sc.exe start {WIN_SERVICE_NAME} failed with {start_status}");
        }

        let mut final_state = String::from("START_PENDING");
        for _ in 0..25 {
            if let Some(st) = windows_query_service_state(WIN_SERVICE_NAME) {
                final_state = st;
                if final_state == "RUNNING" {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        writeln!(
            out,
            "==> Windows Service `{WIN_SERVICE_NAME}` registered and started (state: {final_state})"
        )?;
        writeln!(out)?;
        writeln!(
            out,
            "All set! Next steps:\n  suzu doctor   — verify service & displays\n  suzu launch   — open the web dashboard (http://127.0.0.1:7899/app/)\n  suzu setup    — flash a newly plugged-in USB display\n  suzu pulse    — open the terminal display"
        )?;
        return Ok(ExitCode::SUCCESS);
    }

    // Per-user zero-admin installation path
    let same_exe = std::fs::canonicalize(&current_exe).ok()
        == std::fs::canonicalize(&user_exe).ok()
        && user_exe.is_file();

    writeln!(
        out,
        "Hey! On Windows, a per-user install needs no Administrator rights:"
    )?;
    if same_exe {
        writeln!(out, "  1. Keep {}", user_exe.display())?;
    } else {
        writeln!(out, "  1. Copy suzu.exe to {}", user_exe.display())?;
    }
    writeln!(
        out,
        "  2. Add {} to your User PATH (and notify open apps)",
        user_dir.display()
    )?;
    writeln!(
        out,
        "  3. Create Start Menu shortcut \"Suzu Dashboard\" (`suzu launch`)"
    )?;
    writeln!(out)?;

    if opts.dry_run {
        writeln!(out, "Dry run — nothing changed.")?;
        return Ok(ExitCode::SUCCESS);
    }

    if !opts.yes && !prompt_yes_no("Set up Suzu now?", true, stdin, out)? {
        writeln!(out, "Aborted — nothing changed.")?;
        return Ok(ExitCode::SUCCESS);
    }

    std::fs::create_dir_all(&user_dir)
        .with_context(|| format!("failed to create {}", user_dir.display()))?;
    if !same_exe {
        std::fs::copy(&current_exe, &user_exe).with_context(|| {
            format!(
                "failed to copy {} to {} (stop any running `suzu serve` first if locked)",
                current_exe.display(),
                user_exe.display()
            )
        })?;
        writeln!(out, "==> Installed {}", user_exe.display())?;
    }

    windows_update_path(&user_dir, "User", true)?;
    writeln!(out, "==> Updated User PATH")?;

    windows_create_shortcut(&user_exe, &user_shortcut)?;
    writeln!(out, "==> Created Start Menu shortcut: Suzu Dashboard")?;

    writeln!(out)?;
    writeln!(
        out,
        "All set! Next steps (open a new terminal if `suzu` wasn't on PATH yet):\n  suzu serve               — start the presence display daemon\n  suzu install --service   — install as a boot-time Windows Service (Administrator)\n  suzu launch              — open the web dashboard\n  suzu doctor              — verify everything is healthy"
    )?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(windows)]
fn windows_update_path(dir: &Path, scope: &str, add: bool) -> Result<()> {
    let dir_ps = ps_single_quote(&dir.display().to_string());
    let op = if add { "add" } else { "remove" };
    let script = format!(
        r#"$ErrorActionPreference='Stop';
$dir = {dir_ps};
$cur = [Environment]::GetEnvironmentVariable('Path', '{scope}');
$parts = @();
if ($cur) {{ $parts = $cur -split ';' | Where-Object {{ $_ -and $_.Trim().TrimEnd('\') -ine $dir.TrimEnd('\') }} }}
if ('{op}' -eq 'add') {{ $parts += $dir }}
[Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), '{scope}');
Add-Type -Namespace Win32 -Name NativeMethods -MemberDefinition '[DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);' -ErrorAction SilentlyContinue;
$res = [UIntPtr]::Zero;
[void][Win32.NativeMethods]::SendMessageTimeout([IntPtr]0xffff, 0x1A, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$res);"#
    );
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .with_context(|| format!("failed to update Windows {scope} PATH via PowerShell"))?;
    if !status.success() {
        bail!("updating Windows {scope} PATH failed with {status}");
    }
    Ok(())
}

#[cfg(windows)]
fn windows_create_shortcut(target_exe: &Path, shortcut: &Path) -> Result<()> {
    let exe_ps = ps_single_quote(&target_exe.display().to_string());
    let lnk_ps = ps_single_quote(&shortcut.display().to_string());
    let dir_ps = ps_single_quote(
        &target_exe
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string(),
    );
    let script = format!(
        r#"$ErrorActionPreference='Stop';
$ws = New-Object -ComObject WScript.Shell;
$sc = $ws.CreateShortcut({lnk_ps});
$sc.TargetPath = {exe_ps};
$sc.Arguments = 'launch';
$sc.WorkingDirectory = {dir_ps};
$sc.Description = 'Open the Suzu presence display dashboard';
$sc.WindowStyle = 7;
$sc.Save();"#
    );
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .context("failed to create Start Menu shortcut")?;
    if !status.success() {
        bail!("creating Start Menu shortcut failed with {status}");
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

// ============================================================================
// macOS implementation
// ============================================================================

#[cfg(target_os = "macos")]
fn run_macos(
    opts: &InstallOptions,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let plist_path = home
        .join("Library")
        .join("LaunchAgents")
        .join("org.sylin.suzu.plist");
    let log_dir = home.join("Library").join("Logs").join("Suzu");
    let current_exe =
        std::env::current_exe().context("could not resolve current executable path")?;

    if opts.uninstall {
        writeln!(
            out,
            "Hey! Uninstalling Suzu's LaunchAgent on macOS (no sudo needed):"
        )?;
        writeln!(out, "  1. Unload and remove {}", plist_path.display())?;
        if opts.dry_run {
            writeln!(out, "\nDry run — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }
        if !opts.yes && !prompt_yes_no("Proceed?", true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }
        let _ = std::process::Command::new("launchctl")
            .args(["unload", "-w"])
            .arg(&plist_path)
            .status();
        let _ = std::fs::remove_file(&plist_path);
        writeln!(out, "==> Removed LaunchAgent.")?;
        return Ok(ExitCode::SUCCESS);
    }

    writeln!(
        out,
        "Hey! On macOS, USB serial (/dev/cu.*) needs no sudo or extra group setup:"
    )?;
    if !opts.no_service {
        writeln!(
            out,
            "  1. Install LaunchAgent {} pointing at `{}`",
            plist_path.display(),
            current_exe.display()
        )?;
        writeln!(out, "  2. Load `org.sylin.suzu` with `launchctl`")?;
    } else {
        writeln!(
            out,
            "  (--no-service set — nothing to install; run `suzu serve` directly)"
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    writeln!(out)?;

    if opts.dry_run {
        writeln!(out, "Dry run — nothing changed.")?;
        return Ok(ExitCode::SUCCESS);
    }
    if !opts.yes && !prompt_yes_no("Install and start the LaunchAgent now?", true, stdin, out)? {
        writeln!(out, "Aborted — nothing changed.")?;
        return Ok(ExitCode::SUCCESS);
    }

    if let Some(parent) = plist_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir_all(&log_dir)?;
    let _ = std::process::Command::new("launchctl")
        .args(["unload", "-w"])
        .arg(&plist_path)
        .status();
    std::fs::write(&plist_path, render_macos_plist(&current_exe, &log_dir))?;
    let status = std::process::Command::new("launchctl")
        .args(["load", "-w"])
        .arg(&plist_path)
        .status()
        .context("failed to run launchctl load")?;
    if !status.success() {
        bail!("launchctl load failed with {status}");
    }
    writeln!(out, "==> LaunchAgent org.sylin.suzu loaded.")?;
    writeln!(
        out,
        "\nAll set! Run `suzu doctor`, `suzu launch`, or `suzu pulse`."
    )?;
    Ok(ExitCode::SUCCESS)
}

// ============================================================================
// FreeBSD implementation
// ============================================================================

/// Render a native FreeBSD rc.d script supervised by `/usr/sbin/daemon`.
#[cfg(any(target_os = "freebsd", test))]
pub fn render_freebsd_rc_script(target_user: &str) -> String {
    format!(
        "\
#!/bin/sh
# PROVIDE: suzu
# REQUIRE: LOGIN NETWORKING
# KEYWORD: shutdown

. /etc/rc.subr

name=\"suzu\"
rcvar=\"suzu_enable\"

load_rc_config $name
: ${{suzu_enable:=\"NO\"}}
: ${{suzu_user:=\"{target_user}\"}}
: ${{suzu_config:=\"/var/db/suzu/suzu.toml\"}}

pidfile=\"/var/run/suzu/${{name}}.pid\"
command=\"/usr/sbin/daemon\"
command_args=\"-f -P ${{pidfile}} -r -o /var/log/suzu.log /usr/local/bin/suzu serve --config ${{suzu_config}}\"

start_precmd=\"suzu_precmd\"

suzu_precmd() {{
    install -d -o \"${{suzu_user}}\" -g dialer -m 0750 /var/db/suzu
    install -d -o \"${{suzu_user}}\" -g wheel -m 0750 /var/run/suzu
    touch /var/log/suzu.log
    chown \"${{suzu_user}}:wheel\" /var/log/suzu.log
    chmod 0640 /var/log/suzu.log
}}

run_rc_command \"$1\"
"
    )
}

#[cfg(target_os = "freebsd")]
fn run_freebsd(
    opts: &InstallOptions,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    use std::os::unix::fs::PermissionsExt;

    let version = command_stdout("freebsd-version", &[])
        .map(|s| format!("FreeBSD {}", s.trim()))
        .unwrap_or_else(|| "FreeBSD".to_string());
    let is_root = command_stdout("id", &["-u"])
        .map(|s| s.trim() == "0")
        .unwrap_or(false);
    let target_user = opts
        .user
        .clone()
        .or_else(|| std::env::var("DOAS_USER").ok().filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("SUDO_USER").ok().filter(|s| !s.is_empty()))
        .or_else(|| command_stdout("id", &["-un"]).map(|s| s.trim().to_string()))
        .or_else(|| std::env::var("USER").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "root".to_string());
    let current_exe =
        std::env::current_exe().context("could not resolve current executable path")?;
    let bin_dest = Path::new("/usr/local/bin/suzu");
    let rc_dest = Path::new("/usr/local/etc/rc.d/suzu");

    if !(is_root && opts.yes && !opts.dry_run) {
        if opts.uninstall {
            writeln!(
                out,
                "Hey! On {version}, uninstalling Suzu will remove its system files:"
            )?;
            writeln!(
                out,
                "  1. Stop & disable rc.d service `suzu` and remove {}",
                rc_dest.display()
            )?;
            writeln!(
                out,
                "  2. Remove {} (if installed there)",
                bin_dest.display()
            )?;
        } else {
            writeln!(
                out,
                "Hey! On {version}, Suzu needs a few system pieces so USB displays (`/dev/cuaU*`) work without root and stay live in the background:"
            )?;
            if current_exe == bin_dest {
                writeln!(out, "  1. Keep {} in place", bin_dest.display())?;
            } else {
                writeln!(
                    out,
                    "  1. Install binary to {} (from {})",
                    bin_dest.display(),
                    current_exe.display()
                )?;
            }
            writeln!(
                out,
                "  2. Add `{target_user}` to the `dialer` group (`pw groupmod dialer -m {target_user}`)"
            )?;
            if !opts.no_service {
                writeln!(
                    out,
                    "  3. Install & enable rc.d service `{}` (config in /var/db/suzu/suzu.toml)",
                    rc_dest.display()
                )?;
            }
        }
        writeln!(out)?;
    }

    if !is_root {
        let sudo_args = build_sudo_args(&current_exe, &target_user, opts);
        let elevator = if command_exists("doas") {
            Some("doas")
        } else if command_exists("sudo") {
            Some("sudo")
        } else {
            None
        };
        let cmd_preview = match elevator {
            Some(bin) => format!("{bin} {}", shell_join(&sudo_args)),
            None => shell_join(&sudo_args),
        };

        if opts.dry_run {
            writeln!(out, "Dry run — nothing changed.")?;
            writeln!(out, "To apply, run:\n  {cmd_preview}")?;
            return Ok(ExitCode::SUCCESS);
        }

        let Some(elevator) = elevator else {
            writeln!(
                out,
                "Neither `doas` nor `sudo` is installed. Re-run as root:\n  {cmd_preview}"
            )?;
            return Ok(ExitCode::FAILURE);
        };

        writeln!(
            out,
            "If you let me elevate via {elevator}, I can set this up for you right now."
        )?;
        let proceed = if opts.yes {
            true
        } else {
            prompt_yes_no(&format!("Run with {elevator} now?"), true, stdin, out)?
        };
        if !proceed {
            writeln!(out, "No changes made. Whenever you're ready, run:")?;
            writeln!(out, "  {cmd_preview}")?;
            return Ok(ExitCode::SUCCESS);
        }

        let status = std::process::Command::new(elevator)
            .args(&sudo_args)
            .status()
            .with_context(|| format!("failed to invoke {elevator}"))?;
        return Ok(ExitCode::from(
            status.code().unwrap_or(1).clamp(0, 255) as u8
        ));
    }

    if opts.dry_run {
        writeln!(out, "Dry run — nothing changed.")?;
        return Ok(ExitCode::SUCCESS);
    }

    if !opts.yes {
        let verb = if opts.uninstall {
            "Remove Suzu from this machine?"
        } else {
            "Apply these changes now?"
        };
        if !prompt_yes_no(verb, true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }
    }

    if opts.uninstall {
        let _ = run_cmd_quiet("service", &["suzu", "stop"]);
        let _ = run_cmd_quiet("sysrc", &["-x", "suzu_enable"]);
        let _ = std::fs::remove_file(rc_dest);
        if bin_dest.exists() {
            let _ = std::fs::remove_file(bin_dest);
        }
        writeln!(out, "==> Suzu uninstalled cleanly.")?;
        return Ok(ExitCode::SUCCESS);
    }

    let _ = run_cmd_quiet("service", &["suzu", "stop"]);

    if target_user != "root" && command_exists("pw") {
        let _ = run_cmd_quiet("pw", &["groupmod", "dialer", "-m", &target_user]);
    }

    if let Some(parent) = bin_dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let same_file = std::fs::canonicalize(&current_exe).ok()
        == std::fs::canonicalize(bin_dest).ok()
        && bin_dest.is_file();
    if !same_file {
        let tmp_dest = bin_dest.with_extension("new");
        std::fs::copy(&current_exe, &tmp_dest)?;
        std::fs::set_permissions(&tmp_dest, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&tmp_dest, bin_dest)?;
        writeln!(out, "==> Installed {}", bin_dest.display())?;
    } else {
        std::fs::set_permissions(bin_dest, std::fs::Permissions::from_mode(0o755))?;
        writeln!(out, "==> Verified {}", bin_dest.display())?;
    }

    if !opts.no_service {
        if let Some(parent) = rc_dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(rc_dest, render_freebsd_rc_script(&target_user))?;
        std::fs::set_permissions(rc_dest, std::fs::Permissions::from_mode(0o755))?;
        run_cmd_checked("sysrc", &["suzu_enable=YES"])?;
        run_cmd_checked("service", &["suzu", "start"])?;
        writeln!(out, "==> FreeBSD rc.d service suzu started")?;
    }

    writeln!(out)?;
    writeln!(
        out,
        "All set! Next steps:\n  suzu doctor   — verify service & permissions\n  suzu launch   — open the web dashboard (http://127.0.0.1:7899/app/)\n  suzu setup    — flash a newly plugged-in USB display\n  suzu pulse    — open the terminal display"
    )?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udev_rules_have_modemmanager_ignore_and_no_world_write() {
        assert!(UDEV_RULES.contains("ENV{ID_MM_DEVICE_IGNORE}=\"1\""));
        assert!(UDEV_RULES.contains("GROUP=\"suzu-hw\""));
        assert!(UDEV_RULES.contains("MODE=\"0660\""));
        assert!(!UDEV_RULES.contains("0666"));
    }

    #[test]
    fn systemd_unit_uses_writable_state_directory_for_config() {
        assert!(SYSTEMD_UNIT_TEMPLATE.contains("StateDirectory=suzu/%i"));
        assert!(
            SYSTEMD_UNIT_TEMPLATE.contains(
                "ExecStart=/usr/local/bin/suzu serve --config /var/lib/suzu/%i/suzu.toml"
            )
        );
        assert!(SYSTEMD_UNIT_TEMPLATE.contains("ProtectSystem=full"));
        let openrc = render_openrc_script("test");
        assert!(openrc.contains("/var/lib/suzu/suzu.toml"));
        assert!(openrc.contains("SUZU_USER:-test"));
        assert!(openrc.contains("use udev-postmount udev-settle"));
    }

    #[test]
    fn parses_os_release_pretty_name_and_fallback() {
        let bluefin = "NAME=\"Bluefin\"\nPRETTY_NAME=\"Bluefin 45 (FROM Fedora Silverblue)\"\n";
        assert_eq!(
            parse_os_release_name(bluefin).as_deref(),
            Some("Bluefin 45 (FROM Fedora Silverblue)")
        );
        let minimal = "NAME=Alpine Linux\n";
        assert_eq!(
            parse_os_release_name(minimal).as_deref(),
            Some("Alpine Linux")
        );
        assert_eq!(parse_os_release_name("# empty\n"), None);
    }

    #[test]
    fn linux_plan_explains_selinux_and_ostree_cleanly() {
        let env = LinuxEnv {
            distro_name: "Bluefin 45".into(),
            is_ostree: true,
            selinux_enforcing: true,
            has_restorecon: true,
            init: LinuxInit::Systemd,
            is_root: false,
            target_user: "leo".into(),
            current_exe: PathBuf::from("/home/linuxbrew/.linuxbrew/bin/suzu"),
        };
        let opts = InstallOptions {
            yes: false,
            dry_run: true,
            uninstall: false,
            user: None,
            no_service: false,
            service: false,
            auto_start: false,
        };
        let plan = format_linux_plan(&env, &opts);
        assert!(plan.contains("Bluefin 45 (immutable/OSTree, SELinux Enforcing)"));
        assert!(plan.contains("restorecon"));
        assert!(plan.contains("suzu@leo.service"));
        assert!(plan.contains("/var/lib/suzu/leo/suzu.toml"));
        assert!(plan.contains("ModemManager"));
    }

    #[test]
    fn builds_sudo_reexec_args_preserving_flags() {
        let opts = InstallOptions {
            yes: false,
            dry_run: false,
            uninstall: false,
            user: None,
            no_service: true,
            service: false,
            auto_start: false,
        };
        let args = build_sudo_args(Path::new("/home/linuxbrew/bin/suzu"), "leo", &opts);
        assert_eq!(
            args,
            vec![
                "/home/linuxbrew/bin/suzu",
                "install",
                "--user",
                "leo",
                "--yes",
                "--no-service",
            ]
        );
        assert_eq!(
            shell_join(&args),
            "/home/linuxbrew/bin/suzu install --user leo --yes --no-service"
        );
    }

    #[test]
    fn renders_macos_launch_agent_plist() {
        let plist = render_macos_plist(
            Path::new("/opt/homebrew/bin/suzu"),
            Path::new("/Users/leo/Library/Logs/Suzu"),
        );
        assert!(plist.contains("<string>org.sylin.suzu</string>"));
        assert!(plist.contains("<string>/opt/homebrew/bin/suzu</string>"));
        assert!(plist.contains("<string>serve</string>"));
    }

    #[test]
    fn renders_freebsd_rc_script() {
        let rc = render_freebsd_rc_script("test");
        assert!(rc.contains("# PROVIDE: suzu"));
        assert!(rc.contains("suzu_user:=\"test\""));
        assert!(rc.contains("/var/db/suzu/suzu.toml"));
        assert!(rc.contains("/usr/sbin/daemon"));
    }

    #[test]
    fn renders_void_runit_scripts() {
        let run = render_runit_run_script("test", true, false);
        assert!(run.contains("exec chpst -u test:suzu-hw:dialout /usr/local/bin/suzu serve"));
        assert!(run.contains("/var/lib/suzu/suzu.toml"));
        let log = render_runit_log_script();
        assert!(log.contains("exec svlogd -tt /var/log/suzu"));
    }

    #[test]
    fn powershell_single_quoting_escapes_apostrophes() {
        assert_eq!(
            ps_single_quote(r"C:\Users\O'Neil\suzu"),
            r"'C:\Users\O''Neil\suzu'"
        );
    }

    #[test]
    fn formats_windows_service_bin_path_and_parses_sc_query_state() {
        let bin = windows_service_bin_path(
            Path::new(r"C:\Program Files\Suzu\suzu.exe"),
            Path::new(r"C:\ProgramData\Suzu\suzu.toml"),
        );
        assert_eq!(
            bin,
            "\"C:\\Program Files\\Suzu\\suzu.exe\" serve --service --config \"C:\\ProgramData\\Suzu\\suzu.toml\""
        );

        let running = "\
SERVICE_NAME: Suzu
        TYPE               : 10  WIN32_OWN_PROCESS
        STATE              : 4  RUNNING
                                (STOPPABLE, NOT_PAUSABLE, ACCEPTS_SHUTDOWN)
";
        assert_eq!(parse_sc_query_state(running).as_deref(), Some("RUNNING"));
        let stopped = "        STATE              : 1  STOPPED\n";
        assert_eq!(parse_sc_query_state(stopped).as_deref(), Some("STOPPED"));
        assert_eq!(parse_sc_query_state("FAILED 1060"), None);
    }
}
