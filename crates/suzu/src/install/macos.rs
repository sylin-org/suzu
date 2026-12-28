#[cfg(target_os = "macos")]
use super::{InstallOptions, prompt_yes_no};
#[cfg(target_os = "macos")]
use anyhow::{Context, Result, bail};
#[cfg(target_os = "macos")]
use std::io::{BufRead, Write};
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::process::ExitCode;

/// Render the macOS user LaunchAgent plist.
#[cfg(any(target_os = "macos", test))]
fn render_macos_plist(exe: &Path, log_dir: &Path, config: &Path) -> String {
    let xml = |path: &Path| {
        path.to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let exe_str = xml(exe);
    let config = xml(config);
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
    <string>--config</string>
    <string>{config}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>ExitTimeOut</key>
  <integer>300</integer>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        xml(&stdout_log),
        xml(&stderr_log)
    )
}

#[cfg(target_os = "macos")]
pub(super) fn run_macos(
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

    if opts.plan().removing() {
        writeln!(
            out,
            "Hey! Uninstalling Suzu's LaunchAgent on macOS (no sudo needed):"
        )?;
        writeln!(out, "  1. Unload and remove {}", plist_path.display())?;
        if opts.plan().preview {
            writeln!(out, "\nDry run — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }
        if !opts.yes && !prompt_yes_no("Proceed?", true, stdin, out)? {
            writeln!(out, "Aborted — nothing changed.")?;
            return Ok(ExitCode::SUCCESS);
        }
        let config =
            suzu::config::Config::default_path().context("cannot locate LaunchAgent config")?;
        super::check_owned(
            &plist_path,
            render_macos_plist(&current_exe, &log_dir, &config).as_bytes(),
        )?;
        opts.plan().stop_existing(plist_path.try_exists()?, || {
            let status = std::process::Command::new("launchctl")
                .args(["unload", "-w"])
                .arg(&plist_path)
                .status()?;
            anyhow::ensure!(status.success(), "failed to unload LaunchAgent: {status}");
            Ok(())
        })?;
        super::remove_owned(&plist_path)?;
        writeln!(out, "==> Removed LaunchAgent.")?;
        return Ok(ExitCode::SUCCESS);
    }

    writeln!(
        out,
        "Hey! On macOS, USB serial (/dev/cu.*) needs no sudo or extra group setup:"
    )?;
    if opts.plan().activate() {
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

    if opts.plan().preview {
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
    let config =
        suzu::config::Config::default_path().context("cannot locate LaunchAgent config")?;
    suzu::config::Config::load(Some(&config))?.0.listen_addr()?;
    opts.plan().stop_existing(plist_path.try_exists()?, || {
        let status = std::process::Command::new("launchctl")
            .args(["unload", "-w"])
            .arg(&plist_path)
            .status()?;
        anyhow::ensure!(status.success(), "failed to unload LaunchAgent: {status}");
        Ok(())
    })?;
    std::fs::write(
        &plist_path,
        render_macos_plist(&current_exe, &log_dir, &config),
    )?;
    opts.plan().start_verified(&config, || {
        let status = std::process::Command::new("launchctl")
            .args(["load", "-w"])
            .arg(&plist_path)
            .status()
            .context("failed to run launchctl load")?;
        if !status.success() {
            bail!("launchctl load failed with {status}");
        }
        Ok(())
    })?;
    writeln!(out, "==> LaunchAgent org.sylin.suzu active.")?;
    writeln!(
        out,
        "\nAll set! Run `suzu doctor`, `suzu launch`, or `suzu pulse`."
    )?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_macos_launch_agent_plist() {
        let plist = render_macos_plist(
            Path::new("/opt/homebrew/bin/suzu"),
            Path::new("/Users/leo/Library/Logs/Suzu"),
            Path::new("/Users/leo/A&B/suzu.toml"),
        );
        assert!(plist.contains("<string>org.sylin.suzu</string>"));
        assert!(plist.contains("<string>/opt/homebrew/bin/suzu</string>"));
        assert!(plist.contains("<string>serve</string>"));
        assert!(plist.contains("<string>/Users/leo/A&amp;B/suzu.toml</string>"));
        assert!(plist.contains("<integer>300</integer>"));
    }
}
