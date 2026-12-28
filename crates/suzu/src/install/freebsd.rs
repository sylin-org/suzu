#[cfg(target_os = "freebsd")]
use super::{
    InstallOptions, build_sudo_args, command_exists, command_stdout, prompt_yes_no,
    run_cmd_checked, run_cmd_quiet, shell_join, validate_account,
};
#[cfg(target_os = "freebsd")]
use anyhow::{Context, Result};
#[cfg(target_os = "freebsd")]
use std::io::{BufRead, Write};
#[cfg(target_os = "freebsd")]
use std::path::Path;
#[cfg(target_os = "freebsd")]
use std::process::ExitCode;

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

fn ensure_stopped(code: Option<i32>, stdout: &str, stderr: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        code == Some(1) && stdout.trim() == "suzu is not running." && stderr.trim().is_empty(),
        "cannot confirm rc.d stop ({code:?}): {stdout} {stderr}"
    );
    Ok(())
}

fn startup_setting(code: Option<i32>, stderr: &str) -> anyhow::Result<bool> {
    match (code, stderr.trim()) {
        (Some(0), "") => Ok(true),
        (Some(1), "sysrc: unknown variable 'suzu_enable'") => Ok(false),
        _ => anyhow::bail!("cannot verify suzu_enable ({code:?}): {stderr}"),
    }
}

#[cfg(target_os = "freebsd")]
pub(super) fn run_freebsd(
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
    validate_account(&target_user, opts.plan().preview)?;
    let current_exe =
        std::env::current_exe().context("could not resolve current executable path")?;
    let bin_dest = Path::new("/usr/local/bin/suzu");
    let rc_dest = Path::new("/usr/local/etc/rc.d/suzu");

    if !(is_root && opts.yes && !opts.plan().preview) {
        if opts.plan().removing() {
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
            if opts.plan().activate() {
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

        if opts.plan().preview {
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

    let config = Path::new("/var/db/suzu/suzu.toml");
    if opts.plan().activate() {
        suzu::config::Config::load(Some(config))?.0.listen_addr()?;
    }
    if opts.plan().removing() {
        super::check_owned(bin_dest, &std::fs::read(&current_exe)?)?;
        super::check_owned(rc_dest, render_freebsd_rc_script(&target_user).as_bytes())?;
    }
    opts.plan().stop_existing(rc_dest.try_exists()?, || {
        run_cmd_checked("service", &["suzu", "onestop"])?;
        let probe = std::process::Command::new("service")
            .args(["suzu", "onestatus"])
            .output()?;
        ensure_stopped(
            probe.status.code(),
            &String::from_utf8_lossy(&probe.stdout),
            &String::from_utf8_lossy(&probe.stderr),
        )
    })?;
    if opts.plan().removing() {
        let probe = std::process::Command::new("sysrc")
            .args(["-n", "suzu_enable"])
            .output()?;
        if startup_setting(probe.status.code(), &String::from_utf8_lossy(&probe.stderr))? {
            run_cmd_checked("sysrc", &["-x", "suzu_enable"])?;
        }
        super::remove_owned(rc_dest)?;
        super::remove_owned(bin_dest)?;
        writeln!(
            out,
            "==> Removed Suzu service and binary. Existing configuration retained."
        )?;
        return Ok(ExitCode::SUCCESS);
    }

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

    if opts.plan().activate() {
        if let Some(parent) = rc_dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(rc_dest, render_freebsd_rc_script(&target_user))?;
        std::fs::set_permissions(rc_dest, std::fs::Permissions::from_mode(0o755))?;
        opts.plan().start_verified(config, || {
            run_cmd_checked("sysrc", &["suzu_enable=YES"])?;
            run_cmd_checked("service", &["suzu", "start"])?;
            run_cmd_checked("service", &["suzu", "status"])
        })?;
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
    fn permission_failure_is_neither_stopped_nor_absent() {
        ensure_stopped(Some(1), "suzu is not running.", "").unwrap();
        assert!(ensure_stopped(Some(1), "", "permission denied").is_err());
        assert!(ensure_stopped(Some(0), "running", "").is_err());
        assert!(startup_setting(Some(1), "permission denied").is_err());
        assert!(!startup_setting(Some(1), "sysrc: unknown variable 'suzu_enable'").unwrap());
        assert!(startup_setting(Some(0), "").unwrap());
    }

    #[test]
    fn renders_freebsd_rc_script() {
        let rc = render_freebsd_rc_script("test");
        assert!(rc.contains("# PROVIDE: suzu"));
        assert!(rc.contains("suzu_user:=\"test\""));
        assert!(rc.contains("/var/db/suzu/suzu.toml"));
        assert!(rc.contains("/usr/sbin/daemon"));
    }
}
