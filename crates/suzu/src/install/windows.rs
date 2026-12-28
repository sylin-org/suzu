#[cfg(windows)]
use super::{InstallOptions, prompt_yes_no};
#[cfg(windows)]
use anyhow::{Context, Result};
#[cfg(windows)]
use std::io::{BufRead, Write};
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::process::ExitCode;

#[cfg(windows)]
const WIN_SERVICE_NAME: &str = crate::win_service::SERVICE_NAME;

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
        .join("Suzu Dashboard.url");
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
        .join("Suzu Dashboard.url");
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

pub(crate) fn dashboard_url(exe: &Path) -> String {
    format!(
        "[InternetShortcut]\r\nURL=http://127.0.0.1:7899/app/\r\nIconFile={}\r\nIconIndex=0\r\n",
        exe.display()
    )
}

fn check_removal(current: &Path, installed: &Path, shortcut: &Path) -> anyhow::Result<()> {
    if super::check_owned(installed, &std::fs::read(current)?)? {
        anyhow::ensure!(
            std::fs::canonicalize(current)? != std::fs::canonicalize(installed)?,
            "cannot remove the running executable {}. Run uninstall from a copy outside the installation directory",
            installed.display()
        );
    }
    super::check_owned(shortcut, dashboard_url(installed).as_bytes())?;
    anyhow::ensure!(
        !shortcut.with_extension("lnk").try_exists()?,
        "retaining unverified legacy shortcut {}",
        shortcut.with_extension("lnk").display()
    );
    Ok(())
}

#[cfg(windows)]
pub(super) fn run_windows(
    opts: &InstallOptions,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    use crate::win_service;

    let current_exe =
        std::env::current_exe().context("could not resolve current executable path")?;
    let (user_dir, user_exe, user_shortcut) = windows_user_install_paths()?;
    let (svc_dir, svc_exe, svc_config, svc_shortcut) = windows_service_install_paths();

    if opts.plan().removing() {
        let svc_present = win_service::query_service_state(WIN_SERVICE_NAME)?.is_some()
            || svc_exe.try_exists()?
            || svc_shortcut.try_exists()?;
        let elevated = win_service::is_elevated();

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
        writeln!(
            out,
            "  - Remove per-user Start Menu shortcut, User PATH entry, and {}",
            user_exe.display()
        )?;
        writeln!(out)?;

        if opts.plan().preview {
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
                let code = win_service::reexec_elevated(&current_exe, "install --uninstall --yes")?;
                return Ok(if code == 0 {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                });
            }
            writeln!(
                out,
                "Run this in an Administrator terminal to remove the Windows Service:\n  \"{}\" install --uninstall --yes",
                current_exe.display()
            )?;
            return Ok(ExitCode::FAILURE);
        }
        if !opts.yes && !prompt_yes_no("Proceed with uninstall?", true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }

        check_removal(&current_exe, &user_exe, &user_shortcut)?;
        if svc_present && elevated {
            check_removal(&current_exe, &svc_exe, &svc_shortcut)?;
            win_service::remove_service(WIN_SERVICE_NAME)?;
            super::remove_owned(&svc_shortcut)?;
            win_service::update_registry_path(&svc_dir, true, false)?;
            super::remove_owned(&svc_exe)?;
            let _ = std::fs::remove_dir(&svc_dir);
            writeln!(out, "==> Removed Windows Service `{WIN_SERVICE_NAME}`")?;
        }

        super::remove_owned(&user_shortcut)?;
        win_service::update_registry_path(&user_dir, false, false)?;
        super::remove_owned(&user_exe)?;
        let _ = std::fs::remove_dir(&user_dir);
        writeln!(out, "==> Suzu uninstalled cleanly.")?;
        return Ok(ExitCode::SUCCESS);
    }

    let want_service = if opts.service || opts.auto_start {
        true
    } else if opts.yes || !opts.plan().activate() {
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
        let elevated = win_service::is_elevated();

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
        writeln!(out, "  4. Create Start Menu shortcut \"Suzu Dashboard\"")?;
        writeln!(
            out,
            "  5. Register & start Windows Service `{WIN_SERVICE_NAME}` (auto-start at boot, auto-restart on failure)"
        )?;
        writeln!(out)?;

        if opts.plan().preview {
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
                    let code =
                        win_service::reexec_elevated(&current_exe, "install --service --yes")?;
                    return Ok(if code == 0 {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    });
                }
                writeln!(out, "Aborted — nothing changed.")?;
                return Ok(ExitCode::SUCCESS);
            }
            writeln!(
                out,
                "Administrator rights are required to register the `{WIN_SERVICE_NAME}` Windows Service.\nRun this in an Administrator terminal:\n  & \"{}\" install --service --yes",
                current_exe.display()
            )?;
            return Ok(ExitCode::FAILURE);
        }

        if !opts.yes && !prompt_yes_no("Proceed with Windows Service install?", true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }

        if let Some(cfg_parent) = svc_config.parent() {
            std::fs::create_dir_all(cfg_parent)
                .with_context(|| format!("failed to create {}", cfg_parent.display()))?;
        }
        if !svc_config.try_exists()?
            && let Some(user_cfg) = suzu::config::Config::default_path()
            && user_cfg.try_exists()?
        {
            super::import_preferences(&user_cfg, &svc_config)?;
            writeln!(
                out,
                "==> Migrated saved preferences from {} to {}",
                user_cfg.display(),
                svc_config.display()
            )?;
        }

        suzu::config::Config::load(Some(&svc_config))?
            .0
            .listen_addr()?;
        opts.plan().stop_existing(true, || {
            win_service::stop_service_and_wait(WIN_SERVICE_NAME)
        })?;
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

        win_service::update_registry_path(&svc_dir, true, true)?;
        writeln!(out, "==> Updated System PATH")?;

        win_service::write_dashboard_shortcut(&svc_exe, &svc_shortcut)?;
        writeln!(out, "==> Created Start Menu shortcut: Suzu Dashboard")?;

        let bin_path = windows_service_bin_path(&svc_exe, &svc_config);
        opts.plan().start_verified(&svc_config, || {
            win_service::install_and_start_service(WIN_SERVICE_NAME, &bin_path).map(|_| ())
        })?;
        writeln!(
            out,
            "==> Windows Service {WIN_SERVICE_NAME} active and API ready"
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
    writeln!(out, "  3. Create Start Menu shortcut \"Suzu Dashboard\"")?;
    writeln!(out)?;

    if opts.plan().preview {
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

    win_service::update_registry_path(&user_dir, false, true)?;
    writeln!(out, "==> Updated User PATH")?;

    win_service::write_dashboard_shortcut(&user_exe, &user_shortcut)?;
    writeln!(out, "==> Created Start Menu shortcut: Suzu Dashboard")?;

    writeln!(out)?;
    writeln!(
        out,
        "All set! Next steps (open a new terminal if `suzu` wasn't on PATH yet):\n  suzu serve               — start the presence display daemon\n  suzu install --service   — install as a boot-time Windows Service (Administrator)\n  suzu launch              — open the web dashboard\n  suzu doctor              — verify everything is healthy"
    )?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_uninstall_and_foreign_shortcuts_fail_before_service_removal() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("suzu.exe");
        let other = dir.path().join("copy.exe");
        let url = dir.path().join("dashboard.url");
        std::fs::write(&exe, b"fixture").unwrap();
        std::fs::copy(&exe, &other).unwrap();
        assert!(check_removal(&exe, &exe, &url).is_err());
        check_removal(&other, &exe, &url).unwrap();
        std::fs::write(&url, b"foreign").unwrap();
        assert!(check_removal(&other, &exe, &url).is_err());
        assert_eq!(std::fs::read(&url).unwrap(), b"foreign");
    }

    #[test]
    fn formats_windows_service_bin_path() {
        let bin = windows_service_bin_path(
            Path::new(r"C:\Program Files\Suzu\suzu.exe"),
            Path::new(r"C:\ProgramData\Suzu\suzu.toml"),
        );
        assert_eq!(
            bin,
            "\"C:\\Program Files\\Suzu\\suzu.exe\" serve --service --config \"C:\\ProgramData\\Suzu\\suzu.toml\""
        );
    }
}
