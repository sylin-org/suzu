#[cfg(any(target_os = "linux", test))]
use super::InstallOptions;

fn shared_units(rows: &str, own: &str) -> bool {
    rows.lines()
        .filter_map(|row| row.split_whitespace().next())
        .any(|unit| {
            unit.starts_with("suzu@")
                && unit.ends_with(".service")
                && unit != "suzu@.service"
                && unit != own
        })
}
#[cfg(target_os = "linux")]
use super::{
    build_sudo_args, command_exists, command_stdout, prompt_yes_no, run_cmd_checked, run_cmd_quiet,
    shell_join, validate_account,
};
#[cfg(target_os = "linux")]
use anyhow::{Context, Result};
#[cfg(target_os = "linux")]
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::ExitCode;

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
TimeoutStopSec=infinity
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
retry=\"SIGINT/300\"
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
    steamos: bool,
    distro_name: String,
    is_ostree: bool,
    selinux_enforcing: bool,
    has_restorecon: bool,
    init: LinuxInit,
    is_root: bool,
    target_user: String,
    current_exe: PathBuf,
}

impl LinuxEnv {
    fn bin(&self) -> &'static str {
        if self.steamos {
            "/opt/suzu/bin/suzu"
        } else {
            "/usr/local/bin/suzu"
        }
    }

    fn systemd_unit(&self) -> String {
        if !self.steamos {
            return SYSTEMD_UNIT_TEMPLATE.to_owned();
        }
        SYSTEMD_UNIT_TEMPLATE
            .replace("[Unit]\n", "[Unit]\nRequiresMountsFor=/opt/suzu/bin\n")
            .replace("/usr/local/bin/suzu", self.bin())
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

/// Render a human-friendly Linux install/uninstall plan before touching anything.
#[cfg(any(target_os = "linux", test))]
fn format_linux_plan(env: &LinuxEnv, opts: &InstallOptions) -> String {
    let mut lines = Vec::new();
    if opts.plan().removing() {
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
        lines.push(format!("  3. Remove {} (if installed there)", env.bin()));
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
        if env.steamos {
            lines.push(
                "  Persistent /opt installation, login PATH and SteamOS atomic update keep list"
                    .to_string(),
            );
        }
        let binary = env.bin();
        if env.current_exe == Path::new(binary) {
            lines.push(format!("  {step}. Keep {binary} in place{selinux_suffix}"));
        } else {
            lines.push(format!(
                "  {step}. Install binary to {binary} (from {}){selinux_suffix}",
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

        if let Some(path) = &opts.import_config {
            lines.push(format!(
                "  Import {} only if the service config is absent.",
                path.display()
            ));
        }
        if opts.plan().activate() {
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
        .or_else(|| std::env::var("DOAS_USER").ok().filter(|s| !s.is_empty()))
        .or_else(|| command_stdout("id", &["-un"]).map(|s| s.trim().to_string()))
        .or_else(|| std::env::var("USER").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "root".to_string());
    validate_account(&target_user, opts.plan().preview)?;

    let current_exe =
        std::env::current_exe().context("could not resolve current executable path")?;

    Ok(LinuxEnv {
        steamos: super::steamos::detected(),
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
pub(super) fn run_linux(
    opts: &InstallOptions,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    let env = inspect_linux_env(opts)?;
    if env.steamos {
        anyhow::ensure!(env.init == LinuxInit::Systemd, "SteamOS requires systemd");
        super::steamos::preflight()?;
    }
    if !(env.is_root && opts.yes && !opts.plan().preview) {
        writeln!(out, "{}", format_linux_plan(&env, opts))?;
        writeln!(out)?;
    }

    if !env.is_root {
        let mut elevated = opts.clone();
        // Inspect the actual invoking account before sudo/doas removes XDG.
        // Never infer another account's policy from the caller's environment.
        if opts.plan().activate()
            && !opts.plan().removing()
            && !opts.plan().preview
            && opts.import_config.is_none()
            && command_stdout("id", &["-un"]).is_some_and(|s| s.trim() == env.target_user)
            && let Some(source) = suzu::config::Config::default_path()
            && let Some(dest) = service_path(env.init, &env.target_user)
            && !dest.exists()
        {
            check_user_policy(&dest, &source)?;
            elevated.use_default_config = true;
        }
        let sudo_args = build_sudo_args(&env.current_exe, &env.target_user, &elevated);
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

        if opts.plan().preview {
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

    if opts.plan().preview {
        writeln!(out, "Dry run — nothing changed.")?;
        return Ok(ExitCode::SUCCESS);
    }

    if !opts.yes {
        let verb = if opts.plan().removing() {
            "Remove Suzu from this machine?"
        } else {
            "Apply these changes now?"
        };
        if !prompt_yes_no(verb, true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }
    }

    if opts.plan().removing() {
        execute_linux_uninstall(&env, opts.plan(), out)?;
    } else {
        execute_linux_install(&env, opts, out)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn service_path(init: LinuxInit, user: &str) -> Option<PathBuf> {
    match init {
        LinuxInit::Systemd => Some(Path::new("/var/lib/suzu").join(user).join("suzu.toml")),
        LinuxInit::OpenRc | LinuxInit::Runit => Some("/var/lib/suzu/suzu.toml".into()),
        LinuxInit::None => None,
    }
}

fn check_user_policy(dest: &Path, user_file: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        !user_file.try_exists()?,
        "service uses {} but {} exists. Use --import-config {} to preserve hardware policy",
        dest.display(),
        user_file.display(),
        user_file.display()
    );
    Ok(())
}

fn select_import(
    dest: &Path,
    user_file: &Path,
    explicit: Option<&Path>,
    defaults_confirmed: bool,
) -> anyhow::Result<Option<String>> {
    if dest.try_exists()? {
        anyhow::ensure!(
            explicit.is_none(),
            "refusing to overwrite {}",
            dest.display()
        );
        suzu::config::Config::load(Some(dest))?.0.listen_addr()?;
        return Ok(None);
    }
    let Some(source) = explicit else {
        check_user_policy(dest, user_file)?;
        anyhow::ensure!(
            defaults_confirmed,
            "cannot determine the original XDG configuration for {} after elevation. Run suzu install as the target user, pass --import-config <path>, or explicitly choose --use-default-config",
            dest.display()
        );
        return Ok(None);
    };
    let raw = std::fs::read_to_string(source)?;
    let cfg: suzu::config::Config = toml::from_str(&raw)?;
    cfg.validate()?;
    cfg.listen_addr()?;
    Ok(Some(raw))
}

#[cfg(target_os = "linux")]
fn setup_service_config(env: &LinuxEnv, opts: &InstallOptions, out: &mut dyn Write) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, fchown};
    let Some(dest) = service_path(env.init, &env.target_user) else {
        anyhow::ensure!(
            opts.import_config.is_none(),
            "no supported init system for configuration import"
        );
        return Ok(());
    };
    let user = &env.target_user;
    let passwd = command_stdout("getent", &["passwd", user])
        .or_else(|| {
            std::fs::read_to_string("/etc/passwd")
                .ok()?
                .lines()
                .find(|s| s.split(':').next() == Some(user.as_str()))
                .map(str::to_owned)
        })
        .context("cannot resolve service account home")?;
    let parts: Vec<_> = passwd.trim().split(':').collect();
    anyhow::ensure!(
        parts.len() >= 7 && parts[0] == user && parts[5].starts_with('/'),
        "invalid service account record"
    );
    let uid = parts[2].parse::<u32>()?;
    let home = Path::new(parts[5]).join(".config/suzu/suzu.toml");
    writeln!(out, "Service account {user}, config {}", dest.display())?;
    if let Some(src) = &opts.import_config {
        let meta = src.symlink_metadata()?;
        anyhow::ensure!(
            meta.is_file() && (meta.uid() == uid || meta.uid() == 0),
            "import requires a regular file owned by root or {user}"
        );
    }
    let defaults_confirmed = opts.use_default_config
        || user == "root"
            && std::env::var_os("SUDO_USER").is_none()
            && std::env::var_os("DOAS_USER").is_none();
    if user == "root"
        && opts.import_config.is_none()
        && !dest.try_exists()?
        && let Some(root_config) = suzu::config::Config::default_path()
    {
        check_user_policy(&dest, &root_config)?;
    }
    let Some(raw) = select_import(
        &dest,
        &home,
        opts.import_config.as_deref(),
        defaults_confirmed,
    )?
    else {
        return Ok(());
    };
    let parent = dest.parent().unwrap();
    std::fs::create_dir_all(parent)?;
    anyhow::ensure!(
        parent.symlink_metadata()?.is_dir(),
        "service directory must not be a symlink"
    );
    let tmp = parent.join(format!(".suzu-import-{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(raw.as_bytes())?;
        fchown(&file, Some(uid), None)?;
        file.sync_all()?;
        std::fs::hard_link(&tmp, &dest)?;
        Ok(())
    })();
    let _ = std::fs::remove_file(tmp);
    result
}

fn activate_systemd(
    unit: &str,
    mut run: impl FnMut(&[&str]) -> anyhow::Result<()>,
    status: impl FnOnce(&[&str]) -> Option<String>,
) -> anyhow::Result<()> {
    run(&["daemon-reload"])?;
    run(&["enable", "--now", unit])?;
    check_active(status(&["is-active", unit]), unit)
}

fn check_active(active: Option<String>, unit: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        active.as_deref().map(str::trim) == Some("active"),
        "service {unit} failed to become active; inspect systemctl status {unit}"
    );
    Ok(())
}

// The old service definition controls the first stop during an upgrade.
// Replace only known legacy definitions, then reload before asking for stop.
fn protect_stop(
    path: &Path,
    current: &str,
    legacy: &str,
    reload: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if super::check_owned(path, current.as_bytes()).is_err() {
        anyhow::ensure!(
            super::check_owned(path, legacy.as_bytes())?,
            "service definition disappeared"
        );
        let tmp = path.with_extension(format!("suzu-{}.tmp", std::process::id()));
        let mut file = std::fs::File::create_new(&tmp)?;
        let result = (|| -> anyhow::Result<()> {
            std::io::Write::write_all(&mut file, current.as_bytes())?;
            file.set_permissions(path.metadata()?.permissions())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result?;
    }
    reload()
}

#[cfg(target_os = "linux")]
fn stop_existing(plan: super::InstallPlan, env: &LinuxEnv, unit: &str) -> Result<()> {
    let init = env.init;
    let (file, cmd, args): (_, _, &[&str]) = match init {
        LinuxInit::Systemd => (
            "/etc/systemd/system/suzu@.service",
            "systemctl",
            &["stop", unit],
        ),
        LinuxInit::OpenRc => ("/etc/init.d/suzu", "rc-service", &["suzu", "stop"]),
        LinuxInit::Runit => ("/var/service/suzu", "sv", &["-w", "300", "down", "suzu"]),
        LinuxInit::None => return Ok(()),
    };
    let path = Path::new(file);
    plan.stop_existing(path.try_exists()?, || {
        match init {
            LinuxInit::Systemd => {
                let legacy =
                    SYSTEMD_UNIT_TEMPLATE.replace("TimeoutStopSec=infinity", "TimeoutStopSec=10s");
                let current = env.systemd_unit();
                // Only the shipped previous template is eligible for migration.
                let previous = if env.steamos
                    && super::check_owned(path, SYSTEMD_UNIT_TEMPLATE.as_bytes()).is_ok()
                {
                    SYSTEMD_UNIT_TEMPLATE
                } else {
                    &legacy
                };
                protect_stop(path, &current, previous, || {
                    run_cmd_checked("systemctl", &["daemon-reload"])?;
                    let effective = command_stdout(
                        "systemctl",
                        &["show", unit, "--property=TimeoutStopUSec", "--value"],
                    )
                    .context("cannot verify effective stop policy")?;
                    anyhow::ensure!(
                        effective.trim() == "infinity",
                        "unsafe stop deadline for {unit}: {effective}"
                    );
                    Ok(())
                })?;
            }
            LinuxInit::OpenRc => {
                let current = render_openrc_script(&env.target_user);
                let legacy = current.replace("SIGINT/300", "SIGINT/10/SIGTERM/5");
                protect_stop(path, &current, &legacy, || Ok(()))?;
            }
            LinuxInit::Runit => {
                anyhow::ensure!(
                    std::fs::read_link(path)? == Path::new("/etc/sv/suzu"),
                    "unrecognized runit service"
                );
            }
            LinuxInit::None => unreachable!(),
        }
        run_cmd_checked(cmd, args)
    })
}

#[cfg(target_os = "linux")]
fn execute_linux_install(env: &LinuxEnv, opts: &InstallOptions, out: &mut dyn Write) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let bin_dest = Path::new(env.bin());
    if env.steamos {
        super::steamos::configure(false)?;
    }
    let udev_dest = Path::new("/etc/udev/rules.d/60-suzu.rules");
    let systemd_dest = Path::new("/etc/systemd/system/suzu@.service");
    let openrc_dest = Path::new("/etc/init.d/suzu");
    let unit_name = format!("suzu@{}.service", env.target_user);

    if opts.plan().activate() {
        setup_service_config(env, opts, out)?;
        if let Some(path) = service_path(env.init, &env.target_user) {
            suzu::config::Config::load(Some(&path))?.0.listen_addr()?;
        }
        stop_existing(opts.plan(), env, &unit_name)?;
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

    // 3. Stage in the destination directory for atomic replacement.
    if let Some(parent) = bin_dest.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let same_file = std::fs::canonicalize(&env.current_exe).ok()
        == std::fs::canonicalize(bin_dest).ok()
        && bin_dest.is_file();
    if !same_file {
        let tmp_dest = bin_dest.with_extension(format!("{}.new", std::process::id()));
        let mut tmp = std::fs::File::create_new(&tmp_dest)?;
        let result = (|| -> Result<()> {
            let mut image = std::fs::File::open("/proc/self/exe")?;
            std::io::copy(&mut image, &mut tmp)?;
            tmp.set_permissions(std::fs::Permissions::from_mode(0o755))?;
            tmp.sync_all()?;
            drop(tmp);
            std::fs::rename(&tmp_dest, bin_dest)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp_dest);
        }
        result.with_context(|| format!("failed to install {}", bin_dest.display()))?;
        writeln!(out, "==> Installed {}", bin_dest.display())?;
    } else {
        std::fs::set_permissions(bin_dest, std::fs::Permissions::from_mode(0o755))?;
        writeln!(out, "==> Verified {}", bin_dest.display())?;
    }

    if env.has_restorecon {
        let _ = run_cmd_quiet("restorecon", &["-v", env.bin()]);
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
    if opts.plan().activate()
        && let Some(path) = service_path(env.init, &env.target_user)
    {
        opts.plan().start_verified(&path, || {
            match env.init {
                LinuxInit::Systemd => {
                    std::fs::write(systemd_dest, env.systemd_unit())
                        .with_context(|| format!("failed to write {}", systemd_dest.display()))?;
                    std::fs::set_permissions(systemd_dest, std::fs::Permissions::from_mode(0o644))?;
                    activate_systemd(
                        &unit_name,
                        |args| run_cmd_checked("systemctl", args),
                        |args| command_stdout("systemctl", args),
                    )?;
                    writeln!(out, "==> Service {unit_name} active")?;
                }
                LinuxInit::OpenRc => {
                    let script = render_openrc_script(&env.target_user);
                    std::fs::write(openrc_dest, script)
                        .with_context(|| format!("failed to write {}", openrc_dest.display()))?;
                    std::fs::set_permissions(openrc_dest, std::fs::Permissions::from_mode(0o755))?;
                    run_cmd_checked("rc-update", &["add", "suzu", "default"])?;
                    run_cmd_checked("rc-service", &["suzu", "start"])?;
                    run_cmd_checked("rc-service", &["suzu", "status"])?;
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
                    std::fs::set_permissions(
                        &log_run_path,
                        std::fs::Permissions::from_mode(0o755),
                    )?;

                    let link_path = Path::new("/var/service/suzu");
                    if link_path.symlink_metadata().is_err() {
                        std::os::unix::fs::symlink(sv_dir, link_path).with_context(|| {
                            format!(
                                "failed to symlink {} -> {}",
                                link_path.display(),
                                sv_dir.display()
                            )
                        })?;
                    }
                    run_cmd_checked("sv", &["-w", "15", "up", "suzu"])?;
                    run_cmd_checked("sv", &["check", "suzu"])?;
                    writeln!(out, "==> runit service suzu active")?;
                }
                LinuxInit::None => unreachable!("service path requires an init system"),
            }
            Ok(())
        })?;
        writeln!(out, "==> Suzu API ready")?;
    } else if opts.plan().activate() {
        writeln!(
            out,
            "==> No supported init system detected. Start manually with suzu serve."
        )?;
    }

    writeln!(out)?;
    writeln!(
        out,
        "All set! Next steps:\n  suzu doctor   — verify service & permissions\n  suzu launch   — open the web dashboard (http://127.0.0.1:7899/app/)\n  suzu setup    — flash a newly plugged-in USB display\n  suzu pulse    — open the terminal display"
    )?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn execute_linux_uninstall(
    env: &LinuxEnv,
    plan: super::InstallPlan,
    out: &mut dyn Write,
) -> Result<()> {
    let unit_name = format!("suzu@{}.service", env.target_user);
    super::check_owned(
        Path::new(env.bin()),
        &std::fs::read(std::env::current_exe()?)?,
    )?;
    super::check_owned(
        Path::new("/etc/udev/rules.d/60-suzu.rules"),
        UDEV_RULES.as_bytes(),
    )?;
    if env.init == LinuxInit::Runit {
        let run = render_runit_run_script(
            &env.target_user,
            group_exists("dialout"),
            group_exists("uucp"),
        );
        super::check_owned(Path::new("/etc/sv/suzu/run"), run.as_bytes())?;
        super::check_owned(
            Path::new("/etc/sv/suzu/log/run"),
            render_runit_log_script().as_bytes(),
        )?;
        let link = Path::new("/var/service/suzu");
        if link.is_symlink() {
            anyhow::ensure!(
                std::fs::read_link(link)? == Path::new("/etc/sv/suzu"),
                "foreign runit link"
            );
        }
    }
    stop_existing(plan, env, &unit_name)?;
    match env.init {
        LinuxInit::Systemd => {
            let template = Path::new("/etc/systemd/system/suzu@.service");
            if template.try_exists()? {
                run_cmd_checked("systemctl", &["disable", &unit_name])?;
                for cmd in ["list-units", "list-unit-files"] {
                    let rows = command_stdout(
                        "systemctl",
                        &[cmd, "--no-legend", "--plain", "suzu@*.service"],
                    )
                    .context(
                        "cannot check for other Suzu instances, retaining shared installation",
                    )?;
                    if shared_units(&rows, &unit_name) {
                        writeln!(out, "Other Suzu instances remain. Retained shared files.")?;
                        return Ok(());
                    }
                }
                super::remove_owned(template)?;
                run_cmd_checked("systemctl", &["daemon-reload"])?;
            }
        }
        LinuxInit::OpenRc => {
            if Path::new("/etc/runlevels/default/suzu").try_exists()? {
                run_cmd_checked("rc-update", &["del", "suzu", "default"])?;
            }
            super::remove_owned("/etc/init.d/suzu")?;
        }
        LinuxInit::Runit => {
            for file in [
                "/var/service/suzu",
                "/etc/sv/suzu/run",
                "/etc/sv/suzu/log/run",
            ] {
                super::remove_owned(file)?;
            }
        }
        LinuxInit::None => {
            for file in [
                "/etc/systemd/system/suzu@.service",
                "/etc/init.d/suzu",
                "/etc/sv/suzu/run",
            ] {
                anyhow::ensure!(
                    !Path::new(file).try_exists()?,
                    "cannot verify service stop for {file}, retaining installation"
                );
            }
        }
    }
    super::remove_owned("/etc/udev/rules.d/60-suzu.rules")?;
    if command_exists("udevadm") {
        let _ = run_cmd_quiet("udevadm", &["control", "--reload-rules"]);
    }
    super::remove_owned(env.bin())?;
    if env.steamos {
        super::steamos::configure(true)?;
    }
    writeln!(out, "==> Suzu uninstalled cleanly.")?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_grace_is_extended_before_stop_and_foreign_definitions_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unit");
        for (current, legacy) in [
            (
                SYSTEMD_UNIT_TEMPLATE.to_owned(),
                SYSTEMD_UNIT_TEMPLATE.replace("infinity", "10s"),
            ),
            (
                render_openrc_script("dev"),
                render_openrc_script("dev").replace("SIGINT/300", "SIGINT/10/SIGTERM/5"),
            ),
        ] {
            std::fs::write(&path, &legacy).unwrap();
            let result = protect_stop(&path, &current, &legacy, || {
                assert_eq!(std::fs::read_to_string(&path).unwrap(), current);
                anyhow::bail!("reload failed")
            });
            assert!(result.is_err());
            std::fs::write(&path, "foreign").unwrap();
            assert!(protect_stop(&path, &current, &legacy, || panic!()).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "foreign");
        }
    }

    #[test]
    fn activation_propagates_command_failures() {
        for failure in 0..=3 {
            let mut calls = 0;
            let result = activate_systemd(
                "unit",
                |_| {
                    calls += 1;
                    anyhow::ensure!(calls != failure, "stub failed");
                    Ok(())
                },
                |args| {
                    assert_eq!(args, ["is-active", "unit"]);
                    (failure != 3).then(|| "active".into())
                },
            );
            assert_eq!(result.is_ok(), failure == 0);
            assert_eq!(calls, if failure == 1 { 1 } else { 2 });
        }
    }

    #[test]
    fn service_activation_requires_success_and_preserves_policy() {
        assert!(check_active(None, "unit").is_err());
        assert!(check_active(Some("inactive".into()), "unit").is_err());
        assert!(check_active(Some("active\n".into()), "unit").is_ok());
        assert!(
            service_path(LinuxInit::Systemd, "alice")
                .unwrap()
                .ends_with("alice/suzu.toml")
        );
        let tmp = tempfile::tempdir().unwrap();
        let (src, dest) = (
            tmp.path().join("user.toml"),
            tmp.path().join("service.toml"),
        );
        // Direct elevation without a known XDG path cannot silently enable defaults.
        assert!(
            select_import(&dest, &src, None, false)
                .unwrap_err()
                .to_string()
                .contains("--use-default-config")
        );
        let xdg = tmp.path().join("custom-xdg.toml");
        std::fs::write(&xdg, "auto_update=false").unwrap();
        assert!(check_user_policy(&dest, &xdg).is_err());
        assert_eq!(
            select_import(&dest, &src, Some(&xdg), false)
                .unwrap()
                .unwrap(),
            "auto_update=false"
        );
        assert!(select_import(&dest, &src, None, true).unwrap().is_none());
        let body = "auto_update = false\nignored_ports = ['ttyS0']\n";
        std::fs::write(&src, body).unwrap();
        assert!(select_import(&dest, &src, None, true).is_err());
        assert_eq!(
            select_import(&dest, &src, Some(&src), false)
                .unwrap()
                .unwrap(),
            body
        );
        std::fs::write(&dest, body).unwrap();
        assert!(select_import(&dest, &src, None, true).unwrap().is_none());
        assert!(select_import(&dest, &src, Some(&src), false).is_err());
    }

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
    fn packaged_linux_files_match_the_installer() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/linux");
        // Standalone crates.io sources have no repository packaging directory.
        if !dir.exists() {
            return;
        }
        for (file, expected) in [
            ("60-suzu.rules", UDEV_RULES.to_owned()),
            ("suzu@.service", SYSTEMD_UNIT_TEMPLATE.to_owned()),
            ("openrc-suzu", render_openrc_script("suzu")),
        ] {
            let shipped = std::fs::read_to_string(dir.join(file)).unwrap();
            assert_eq!(
                shipped.replace("\r\n", "\n").trim(),
                expected.trim(),
                "{file}"
            );
        }
    }

    #[test]
    fn linux_plan_explains_selinux_and_ostree_cleanly() {
        let env = LinuxEnv {
            steamos: false,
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
            import_config: None,
            use_default_config: false,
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
        assert_eq!(env.systemd_unit(), SYSTEMD_UNIT_TEMPLATE);
        let steam = LinuxEnv {
            steamos: true,
            is_ostree: false,
            ..env
        };
        assert!(format_linux_plan(&steam, &opts).contains("/opt/suzu/bin/suzu"));
        assert!(
            steam
                .systemd_unit()
                .contains("RequiresMountsFor=/opt/suzu/bin")
        );
        assert!(
            steam
                .systemd_unit()
                .contains("ExecStart=/opt/suzu/bin/suzu serve")
        );
        assert!(!steam.systemd_unit().contains("/usr/local"));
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
    fn shared_instances_retain_files() {
        assert!(shared_units(
            "suzu@other.service enabled",
            "suzu@me.service"
        ));
        assert!(!shared_units(
            "suzu@.service disabled\nsuzu@me.service inactive",
            "suzu@me.service"
        ));
    }
}
