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
#[cfg(target_os = "linux")]
mod steamos;
#[cfg(any(windows, test))]
pub(crate) mod windows;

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

/// One resolved service intent drives preview, escalation and execution.
/// Platform adapters supply the concrete file and service-manager operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServiceAction {
    LeaveAlone,
    StartAndVerify,
    Remove,
}
#[derive(Debug, Clone, Copy)]
struct InstallPlan {
    service: ServiceAction,
    preview: bool,
}
impl InstallOptions {
    fn plan(&self) -> InstallPlan {
        let service = if self.uninstall {
            ServiceAction::Remove
        } else if self.no_service {
            ServiceAction::LeaveAlone
        } else {
            ServiceAction::StartAndVerify
        };
        InstallPlan {
            service,
            preview: self.dry_run,
        }
    }
    fn validate_intent(&self) -> Result<()> {
        anyhow::ensure!(
            !(self.no_service && (self.service || self.auto_start || self.uninstall))
                && !(self.uninstall && (self.service || self.auto_start)),
            "conflicting service actions"
        );
        Ok(())
    }
}
/// Match the responder against the planned binary, startup and configuration.
/// A manager accepting a start request is insufficient evidence of readiness.
struct ExpectedService {
    config: std::path::PathBuf,
    address: String,
    auto_update: bool,
    since: u64,
}
impl ExpectedService {
    fn inspect(config: &std::path::Path) -> Result<Self> {
        let (cfg, _) = suzu::config::Config::load(Some(config))?;
        Ok(Self {
            config: config.to_owned(),
            address: cfg.listen_addr()?.to_string(),
            auto_update: cfg.auto_update,
            since: suzu::ingest::http_api::unix_now_ms(),
        })
    }
    fn check(&self, body: &str) -> Result<()> {
        let info: serde_json::Value = serde_json::from_str(body)?;
        anyhow::ensure!(
            info["version"] == env!("CARGO_PKG_VERSION")
                && info["config_path"].as_str().map(std::path::Path::new) == Some(&self.config)
                && info["auto_update"] == self.auto_update
                && info["started_at_unix_ms"]
                    .as_u64()
                    .is_some_and(|t| t >= self.since),
            "service identity or update policy differs from the plan at {}",
            self.address
        );
        Ok(())
    }
    fn observe(&self) -> Result<()> {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match suzu::http_client::request(
                &self.address,
                "GET",
                "/api/v1/info",
                "",
                "text/plain",
                Duration::from_millis(500),
                Duration::from_millis(500),
            ) {
                Ok((200, body)) => return self.check(&body),
                outcome if Instant::now() >= deadline => anyhow::bail!(
                    "service did not become ready at {} ({})",
                    self.address,
                    match outcome {
                        Ok((status, _)) => status.to_string(),
                        Err(e) => e.to_string(),
                    }
                ),
                _ => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
}
impl InstallPlan {
    fn start_verified(
        self,
        path: &std::path::Path,
        start: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if self.preview || !self.activate() {
            return Ok(());
        }
        let service = ExpectedService::inspect(path)?;
        start()?;
        service.observe()
    }
    fn activate(self) -> bool {
        self.service == ServiceAction::StartAndVerify
    }
    fn removing(self) -> bool {
        self.service == ServiceAction::Remove
    }
    fn stop_existing(self, registered: bool, stop: impl FnOnce() -> Result<()>) -> Result<()> {
        if !self.preview && self.service != ServiceAction::LeaveAlone && registered {
            stop()?;
        }
        Ok(())
    }
}
#[cfg(any(windows, test))]
fn import_preferences(source: &std::path::Path, dest: &std::path::Path) -> Result<()> {
    use std::io::Write;
    let bytes = std::fs::read(source)?;
    let cfg: suzu::config::Config = toml::from_str(std::str::from_utf8(&bytes)?)?;
    cfg.validate()?;
    let tmp = dest.with_extension(format!("{}.import", std::process::id()));
    let mut f = std::fs::File::create_new(&tmp)?;
    let result = (|| -> Result<()> {
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::hard_link(&tmp, dest)?;
        Ok(())
    })();
    let cleanup = remove_owned(tmp);
    result.and(cleanup)
}

/// Refuse to act on a path whose contents no longer match the installer.
/// In particular, do not follow a symlink to an unrelated service or program.
fn check_owned(path: &std::path::Path, expected: &[u8]) -> Result<bool> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
        Ok(meta) => anyhow::ensure!(
            meta.is_file()
                && meta.len() == expected.len() as u64
                && std::fs::read(path)? == expected,
            "retaining unrecognized or modified {} (use the matching Suzu installer)",
            path.display()
        ),
    }
    Ok(true)
}

fn remove_owned(path: impl AsRef<std::path::Path>) -> Result<()> {
    match std::fs::remove_file(path.as_ref()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => anyhow::bail!("cannot remove {}: {err}", path.as_ref().display()),
    }
}

pub fn run(opts: InstallOptions) -> Result<ExitCode> {
    opts.validate_intent()?;
    #[cfg(not(windows))]
    anyhow::ensure!(
        !opts.service && !opts.auto_start,
        "--service and --auto-start are Windows only"
    );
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
    #[test]
    fn service_plan_never_stops_an_excluded_service() {
        let mut opts = InstallOptions {
            yes: true,
            dry_run: false,
            uninstall: false,
            user: None,
            import_config: None,
            use_default_config: false,
            no_service: true,
            service: false,
            auto_start: false,
        };
        assert!(!opts.plan().activate());
        opts.plan().stop_existing(true, || panic!()).unwrap();
        opts.service = true;
        assert!(opts.validate_intent().is_err());
        opts.no_service = false;
        opts.dry_run = true;
        opts.plan().stop_existing(true, || panic!()).unwrap();
        opts.dry_run = false;
        assert!(
            opts.plan()
                .stop_existing(true, || anyhow::bail!("denied"))
                .is_err()
        );
        opts.service = false;
        opts.uninstall = true;
        assert!(opts.plan().removing());
        opts.plan().stop_existing(false, || panic!()).unwrap();
    }
    #[test]
    fn migration_never_overwrites_config() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("user.toml");
        let dst = tmp.path().join("service.toml");
        assert!(import_preferences(&src, &dst).is_err());
        std::fs::write(&src, "auto_update=false").unwrap();
        import_preferences(&src, &dst).unwrap();
        std::fs::write(&src, "auto_update=true").unwrap();
        assert!(import_preferences(&src, &dst).is_err());
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "auto_update=false");
    }
    #[test]
    fn readiness_requires_fresh_instance_and_selected_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "auto_update=false").unwrap();
        let expected = ExpectedService::inspect(&path).unwrap();
        let mut info = serde_json::json!({"version":env!("CARGO_PKG_VERSION"),"started_at_unix_ms":expected.since,"auto_update":false,"config_path":path});
        expected.check(&info.to_string()).unwrap();
        for (k, v) in [
            ("auto_update", serde_json::json!(true)),
            ("started_at_unix_ms", serde_json::json!(0)),
            ("config_path", serde_json::json!("other")),
        ] {
            let old = std::mem::replace(&mut info[k], v);
            assert!(expected.check(&info.to_string()).is_err());
            info[k] = old;
        }
        let plan = InstallPlan {
            service: ServiceAction::StartAndVerify,
            preview: true,
        };
        plan.start_verified(&path, || panic!()).unwrap();
        let live = InstallPlan {
            preview: false,
            ..plan
        };
        assert!(
            live.start_verified(&path, || anyhow::bail!("start denied"))
                .is_err()
        );
    }

    #[test]
    fn repeated_removal_is_safe_and_non_file_conflicts_are_reported() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("owned");
        let keep = root.path().join("user.toml");
        std::fs::write(&keep, "auto_update=false").unwrap();
        std::fs::write(&file, "service").unwrap();
        assert!(check_owned(&file, b"foreign").is_err());
        assert!(check_owned(&file, b"service").unwrap());
        remove_owned(&file).unwrap();
        assert!(!check_owned(&file, b"service").unwrap());
        remove_owned(&file).unwrap();
        assert!(remove_owned(root.path()).is_err());
        assert_eq!(std::fs::read_to_string(&keep).unwrap(), "auto_update=false");
    }
}
