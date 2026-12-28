//! `suzu install` — friendly, transparent, OS-aware host setup & uninstall.
//!
//! Explains what the host OS needs before touching anything, asks before
//! elevating via `sudo` on Linux, and requires zero admin rights on Windows
//! and macOS. All OS configuration templates live right inside the binary so
//! `suzu install` works identically whether Suzu came from Homebrew, npm,
//! Cargo, or a release tarball.

use std::io::{self, BufRead, Write};
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use anyhow::{Context, bail};

#[cfg(any(target_os = "freebsd", test))]
mod freebsd;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(any(windows, test))]
mod windows;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct InstallOptions {
    pub yes: bool,
    pub dry_run: bool,
    pub uninstall: bool,
    pub user: Option<String>,
    pub import_config: Option<std::path::PathBuf>,
    pub use_default_config: bool,
    pub no_service: bool,
    pub service: bool,
    pub auto_start: bool,
}

pub fn run(opts: InstallOptions) -> Result<ExitCode> {
    #[cfg(not(target_os = "linux"))]
    anyhow::ensure!(
        opts.import_config.is_none() && !opts.use_default_config,
        "--import-config and --use-default-config are Linux only"
    );
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut out = io::stdout();

    #[cfg(target_os = "linux")]
    {
        linux::run_linux(&opts, &mut reader, &mut out)
    }

    #[cfg(windows)]
    {
        windows::run_windows(&opts, &mut reader, &mut out)
    }

    #[cfg(target_os = "macos")]
    {
        macos::run_macos(&opts, &mut reader, &mut out)
    }

    #[cfg(target_os = "freebsd")]
    {
        freebsd::run_freebsd(&opts, &mut reader, &mut out)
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
    if let Some(path) = &opts.import_config {
        args.extend(["--import-config".into(), path.display().to_string()]);
    }
    if opts.use_default_config {
        args.push("--use-default-config".to_string());
    }
    if opts.no_service {
        args.push("--no-service".to_string());
    }
    if opts.uninstall {
        args.push("--uninstall".to_string());
    }
    args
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

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn command_exists(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

#[cfg(any(test, target_os = "linux", target_os = "freebsd"))]
fn safe_account(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(['-', '.'])
        && !name.bytes().all(|b| b.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn validate_account(name: &str, dry_run: bool) -> Result<()> {
    anyhow::ensure!(safe_account(name), "invalid service account name");
    if !dry_run {
        anyhow::ensure!(
            command_stdout("id", &["-u", name]).is_some(),
            "service account {name} does not exist"
        );
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_accounts_are_safe_in_init_scripts() {
        for good in ["_suzu", "Lab-2", "leo.test", "root", "2lab"] {
            assert!(safe_account(good));
        }
        for bad in [
            "", "-u", "123", "a:b", "a\nb", "a b", "a;b", "a$", "a/b", "..", "a%",
        ] {
            assert!(!safe_account(bad));
        }
    }

    #[test]
    fn builds_sudo_reexec_args_preserving_flags() {
        let opts = InstallOptions {
            yes: false,
            dry_run: false,
            uninstall: false,
            user: None,
            import_config: None,
            use_default_config: false,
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
}
