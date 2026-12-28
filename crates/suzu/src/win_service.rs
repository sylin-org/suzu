//! Native Windows Service Control Manager (SCM), Registry PATH, and UAC helpers.
//!
//! Uses `windows-sys` directly — zero extra crates, zero `sc.exe` / `net.exe` /
//! `powershell.exe` shell-outs, and zero console windows.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::sync::watch;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT,
    ERROR_FILE_NOT_FOUND, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NOT_ACTIVE, ERROR_SERVICE_SPECIFIC_ERROR, GetLastError, HANDLE, NO_ERROR,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    RegisterServiceCtrlHandlerExW, SC_ACTION, SC_ACTION_RESTART, SC_MANAGER_ALL_ACCESS,
    SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS,
    SERVICE_CONTINUE_PENDING, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN,
    SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
    SERVICE_NO_CHANGE, SERVICE_PAUSE_PENDING, SERVICE_PAUSED, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SW_SHOWNORMAL, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

pub const SERVICE_NAME: &str = "Suzu";
pub const SERVICE_DISPLAY_NAME: &str = "Suzu Presence Display Service";
pub const SERVICE_DESCRIPTION: &str =
    "Tiny, offline, loopback-only presence display service for USB displays and terminals.";

type RunnerFn =
    Box<dyn FnOnce(watch::Receiver<bool>, Box<dyn FnOnce() + Send>) -> Result<()> + Send>;

struct ServiceSlot {
    runner: Option<RunnerFn>,
    outcome: Option<Result<()>>,
}

static SERVICE_SLOT: OnceLock<Mutex<ServiceSlot>> = OnceLock::new();

struct CtrlContext {
    status_handle: AtomicIsize,
    shutdown_tx: watch::Sender<bool>,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn state_name(state: u32) -> &'static str {
    match state {
        SERVICE_STOPPED => "STOPPED",
        SERVICE_START_PENDING => "START_PENDING",
        SERVICE_STOP_PENDING => "STOP_PENDING",
        SERVICE_RUNNING => "RUNNING",
        SERVICE_CONTINUE_PENDING => "CONTINUE_PENDING",
        SERVICE_PAUSE_PENDING => "PAUSE_PENDING",
        SERVICE_PAUSED => "PAUSED",
        _ => "UNKNOWN",
    }
}

fn report_status(
    handle: SERVICE_STATUS_HANDLE,
    state: u32,
    controls_accepted: u32,
    win32_exit: u32,
    service_exit: u32,
    checkpoint: u32,
    wait_hint_ms: u32,
) {
    if handle.is_null() {
        return;
    }
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls_accepted,
        dwWin32ExitCode: win32_exit,
        dwServiceSpecificExitCode: service_exit,
        dwCheckPoint: checkpoint,
        dwWaitHint: wait_hint_ms,
    };
    // SAFETY: `handle` is a valid SERVICE_STATUS_HANDLE returned by RegisterServiceCtrlHandlerExW
    // and `status` is a valid initialized SERVICE_STATUS struct on the stack.
    unsafe {
        let _ = SetServiceStatus(handle, &status);
    }
}

unsafe extern "system" fn ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    context: *mut c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if !context.is_null() {
                // SAFETY: `context` points to a leaked `Arc<CtrlContext>` that lives until
                // after `SERVICE_STOPPED` is reported in `service_main`.
                let ctx = unsafe { &*(context as *const CtrlContext) };
                let handle = ctx.status_handle.load(Ordering::Acquire) as SERVICE_STATUS_HANDLE;
                report_status(handle, SERVICE_STOP_PENDING, 0, NO_ERROR, 0, 1, 300_000);
                let _ = ctx.shutdown_tx.send(true);
            }
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let runner = SERVICE_SLOT
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|mut slot| slot.runner.take());
    let Some(runner) = runner else {
        return;
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let ctx = Arc::new(CtrlContext {
        status_handle: AtomicIsize::new(0),
        shutdown_tx,
    });
    let ctx_ptr = Arc::into_raw(Arc::clone(&ctx)) as *mut c_void;

    let name_w = wide_null(SERVICE_NAME);
    // SAFETY: `name_w` is NUL-terminated UTF-16, `ctrl_handler` has the required extern "system"
    // ABI, and `ctx_ptr` stays valid until after `SERVICE_STOPPED` is reported below.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(name_w.as_ptr(), Some(ctrl_handler), ctx_ptr) };
    if handle.is_null() {
        // SAFETY: reclaim the leaked Arc since registration failed and no handler can fire.
        let _ = unsafe { Arc::from_raw(ctx_ptr as *const CtrlContext) };
        return;
    }
    ctx.status_handle.store(handle as isize, Ordering::Release);

    report_status(handle, SERVICE_START_PENDING, 0, NO_ERROR, 0, 1, 5_000);

    let ready_ctx = Arc::clone(&ctx);
    let on_ready: Box<dyn FnOnce() + Send> = Box::new(move || {
        let h = ready_ctx.status_handle.load(Ordering::Acquire) as SERVICE_STATUS_HANDLE;
        report_status(
            h,
            SERVICE_RUNNING,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
            NO_ERROR,
            0,
            0,
            0,
        );
    });

    let outcome = runner(shutdown_rx, on_ready);

    let (win32_exit, svc_exit) = match &outcome {
        Ok(()) => (NO_ERROR, 0),
        Err(_) => (ERROR_SERVICE_SPECIFIC_ERROR, 1),
    };
    if let Some(slot_lock) = SERVICE_SLOT.get()
        && let Ok(mut slot) = slot_lock.lock()
    {
        slot.outcome = Some(outcome);
    }

    report_status(handle, SERVICE_STOPPED, 0, win32_exit, svc_exit, 0, 0);

    // SAFETY: SCM guarantees no further calls to `ctrl_handler` after `SERVICE_STOPPED`.
    let _ = unsafe { Arc::from_raw(ctx_ptr as *const CtrlContext) };
}

/// Connect to the Windows Service Control Manager and block until the service stops.
pub fn run_dispatcher<F>(runner: F) -> Result<()>
where
    F: FnOnce(watch::Receiver<bool>, Box<dyn FnOnce() + Send>) -> Result<()> + Send + 'static,
{
    let slot = SERVICE_SLOT.get_or_init(|| {
        Mutex::new(ServiceSlot {
            runner: None,
            outcome: None,
        })
    });
    {
        let mut guard = slot.lock().expect("service slot lock");
        guard.runner = Some(Box::new(runner));
        guard.outcome = None;
    }

    let mut name_w = wide_null(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name_w.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];

    // SAFETY: `table` is properly NUL-terminated and `name_w` stays alive for the duration of
    // `StartServiceCtrlDispatcherW`.
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT {
            bail!(
                "`suzu serve --service` must be started by Windows Service Control Manager \
                 (run `suzu serve` interactively, or `suzu install --service` as Administrator)"
            );
        }
        bail!("StartServiceCtrlDispatcherW failed with Win32 error {code}");
    }

    if let Ok(mut guard) = slot.lock()
        && let Some(outcome) = guard.outcome.take()
    {
        return outcome;
    }
    Ok(())
}

// ============================================================================
// Native Win32 SCM, Elevation, and Registry PATH helpers (zero shell-outs)
// ============================================================================

/// Return true if the current process token is elevated (Administrator).
pub fn is_elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess() returns a pseudo-handle valid for OpenProcessToken.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 || token.is_null() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut out_len: u32 = 0;
    // SAFETY: `token` is valid and `elevation` matches TokenElevation size.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut out_len,
        )
    };
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// Re-launch `exe` with `args` under UAC elevation via native `ShellExecuteExW("runas")`.
pub fn reexec_elevated(exe: &Path, args: &str) -> Result<u32> {
    let verb_w = wide_null("runas");
    let file_w = wide_null(&exe.display().to_string());
    let params_w = wide_null(args);

    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb_w.as_ptr();
    info.lpFile = file_w.as_ptr();
    info.lpParameters = params_w.as_ptr();
    info.nShow = SW_SHOWNORMAL;

    // SAFETY: all wide string pointers remain alive through `ShellExecuteExW`.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        bail!("UAC elevation failed or was cancelled (Win32 error {code})");
    }
    if info.hProcess.is_null() {
        return Ok(0);
    }
    // SAFETY: `hProcess` was returned because SEE_MASK_NOCLOSEPROCESS was set.
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
    }
    let mut exit_code: u32 = 0;
    unsafe {
        let _ = GetExitCodeProcess(info.hProcess, &mut exit_code);
        CloseHandle(info.hProcess);
    }
    Ok(exit_code)
}

/// Query the current state string (`RUNNING`, `STOPPED`, etc.) of a Windows Service.
pub fn query_service_state(name: &str) -> Result<Option<String>> {
    // SAFETY: read-only SCM connect + query.
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        bail!(
            "cannot open service manager: {}",
            std::io::Error::last_os_error()
        );
    }
    let name_w = wide_null(name);
    let svc = unsafe { OpenServiceW(scm, name_w.as_ptr(), SERVICE_QUERY_STATUS) };
    if svc.is_null() {
        let code = unsafe { GetLastError() };
        unsafe { CloseServiceHandle(scm) };
        if code == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(None);
        }
        bail!("cannot inspect {name}: Win32 error {code}");
    }
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { QueryServiceStatus(svc, &mut status) };
    let error = (ok == 0).then(std::io::Error::last_os_error);
    unsafe {
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
    }
    if let Some(err) = error {
        return Err(err.into());
    }
    Ok(Some(state_name(status.dwCurrentState).to_owned()))
}

fn wait_for_running(
    mut poll: impl FnMut() -> Result<u32>,
    mut pause: impl FnMut(),
) -> Result<String> {
    for _ in 0..25 {
        let state = poll()?;
        match state {
            SERVICE_RUNNING => return Ok(state_name(state).to_owned()),
            SERVICE_START_PENDING | SERVICE_CONTINUE_PENDING => pause(),
            _ => bail!(
                "service registered but startup failed (state: {})",
                state_name(state)
            ),
        }
    }
    bail!("service registered but startup still pending")
}

/// Stop a Windows Service and wait up to 300 seconds for `SERVICE_STOPPED`.
pub fn stop_service_and_wait(name: &str) -> Result<()> {
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        bail!(
            "cannot open service manager: {}",
            std::io::Error::last_os_error()
        );
    }
    let svc = unsafe { OpenServiceW(scm, wide_null(name).as_ptr(), SERVICE_ALL_ACCESS) };
    let result = (|| -> Result<()> {
        if svc.is_null() {
            let code = unsafe { GetLastError() };
            if code == ERROR_SERVICE_DOES_NOT_EXIST {
                return Ok(());
            }
            bail!("cannot inspect {name}: Win32 error {code}");
        }
        let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        let deadline = std::time::Instant::now() + Duration::from_secs(300);
        let mut sent = false;
        loop {
            if unsafe { QueryServiceStatus(svc, &mut status) } == 0 {
                bail!("cannot verify {name}: {}", std::io::Error::last_os_error());
            }
            if status.dwCurrentState == SERVICE_STOPPED {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                bail!("timed out waiting for {name} to stop, retaining installation");
            }
            if !sent && status.dwCurrentState != SERVICE_STOP_PENDING {
                if unsafe { ControlService(svc, SERVICE_CONTROL_STOP, &mut status) } == 0
                    && unsafe { GetLastError() } != ERROR_SERVICE_NOT_ACTIVE
                {
                    bail!(
                        "could not request stop for {name}: {}",
                        std::io::Error::last_os_error()
                    );
                }
                sent = true;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    })();
    unsafe {
        if !svc.is_null() {
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
    }
    result
}

pub fn install_and_start_service(name: &str, bin_path: &str) -> Result<String> {
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        let code = unsafe { GetLastError() };
        bail!("OpenSCManagerW failed (Win32 error {code}) — Administrator rights required");
    }

    let name_w = wide_null(name);
    let display_w = wide_null(SERVICE_DISPLAY_NAME);
    let bin_w = wide_null(bin_path);

    let mut svc = unsafe { OpenServiceW(scm, name_w.as_ptr(), SERVICE_ALL_ACCESS) };
    if svc.is_null() {
        svc = unsafe {
            CreateServiceW(
                scm,
                name_w.as_ptr(),
                display_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if svc.is_null() {
            let code = unsafe { GetLastError() };
            unsafe { CloseServiceHandle(scm) };
            bail!("CreateServiceW failed for `{name}` (Win32 error {code})");
        }
    } else {
        let ok = unsafe {
            ChangeServiceConfigW(
                svc,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                display_w.as_ptr(),
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            unsafe {
                CloseServiceHandle(svc);
                CloseServiceHandle(scm);
            }
            bail!("ChangeServiceConfigW failed for `{name}` (Win32 error {code})");
        }
    }

    // Set human-readable service description.
    let mut desc_w = wide_null(SERVICE_DESCRIPTION);
    let desc = SERVICE_DESCRIPTIONW {
        lpDescription: desc_w.as_mut_ptr(),
    };
    unsafe {
        let _ = ChangeServiceConfig2W(
            svc,
            SERVICE_CONFIG_DESCRIPTION,
            (&desc as *const SERVICE_DESCRIPTIONW).cast::<c_void>(),
        );
    }

    // Configure automatic restart on failure (5s, 5s, 10s; reset counter after 24h).
    let mut actions = [
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 10_000,
        },
    ];
    let failure = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86_400,
        lpRebootMsg: std::ptr::null_mut(),
        lpCommand: std::ptr::null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    unsafe {
        let _ = ChangeServiceConfig2W(
            svc,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            (&failure as *const SERVICE_FAILURE_ACTIONSW).cast::<c_void>(),
        );
    }

    // Start the service and wait briefly for RUNNING.
    let started = unsafe { StartServiceW(svc, 0, std::ptr::null()) };
    if started == 0 {
        let code = unsafe { GetLastError() };
        if code != ERROR_SERVICE_ALREADY_RUNNING {
            unsafe {
                CloseServiceHandle(svc);
                CloseServiceHandle(scm);
            }
            bail!("StartServiceW failed for `{name}` (Win32 error {code})");
        }
    }

    let result = wait_for_running(
        || {
            let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
            if unsafe { QueryServiceStatus(svc, &mut status) } == 0 {
                bail!("cannot verify {name}: {}", std::io::Error::last_os_error());
            }
            Ok(status.dwCurrentState)
        },
        || std::thread::sleep(Duration::from_millis(200)),
    );
    unsafe {
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
    }
    let _ = SERVICE_NO_CHANGE;
    result
}

/// Stop and delete a Windows Service if present.
pub fn remove_service(name: &str) -> Result<()> {
    stop_service_and_wait(name)?;
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        let code = unsafe { GetLastError() };
        bail!("OpenSCManagerW failed (Win32 error {code})");
    }
    let name_w = wide_null(name);
    let svc = unsafe { OpenServiceW(scm, name_w.as_ptr(), SERVICE_ALL_ACCESS) };
    if svc.is_null() {
        let code = unsafe { GetLastError() };
        unsafe { CloseServiceHandle(scm) };
        if code == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(());
        }
        bail!("OpenServiceW failed for `{name}` (Win32 error {code})");
    }
    let ok = unsafe { DeleteService(svc) };
    let code = if ok == 0 {
        unsafe { GetLastError() }
    } else {
        NO_ERROR
    };
    unsafe {
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
    }
    if ok == 0 {
        bail!("DeleteService failed for `{name}` (Win32 error {code})");
    }
    Ok(())
}

/// Add or remove `dir` from the User or Machine Windows Registry `Path` and broadcast `WM_SETTINGCHANGE`.
pub fn update_registry_path(dir: &Path, machine_scope: bool, add: bool) -> Result<()> {
    let (root, subkey_str) = if machine_scope {
        (
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        )
    } else {
        (HKEY_CURRENT_USER, "Environment")
    };
    let subkey_w = wide_null(subkey_str);
    let val_w = wide_null("Path");

    let mut hkey = std::ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            root,
            subkey_w.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != NO_ERROR {
        bail!("RegOpenKeyExW({subkey_str}) failed with Win32 error {status}");
    }

    let mut reg_type: u32 = REG_EXPAND_SZ;
    let mut byte_len: u32 = 0;
    let q1 = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };

    let current = if q1 == NO_ERROR && byte_len >= 2 {
        let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
        let mut actual_len = (buf.len() * 2) as u32;
        let q2 = unsafe {
            RegQueryValueExW(
                hkey,
                val_w.as_ptr(),
                std::ptr::null_mut(),
                &mut reg_type,
                buf.as_mut_ptr().cast::<u8>(),
                &mut actual_len,
            )
        };
        if q2 != NO_ERROR {
            unsafe { RegCloseKey(hkey) };
            bail!("RegQueryValueExW(Path) failed with Win32 error {q2}");
        }
        let u16_count = (actual_len as usize) / 2;
        let trimmed = buf[..u16_count]
            .iter()
            .copied()
            .take_while(|&c| c != 0)
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&trimmed)
    } else if q1 == ERROR_FILE_NOT_FOUND {
        String::new()
    } else {
        unsafe { RegCloseKey(hkey) };
        bail!("RegQueryValueExW(Path) failed with Win32 error {q1}");
    };

    let target = dir.display().to_string();
    let target_norm = target.trim().trim_end_matches('\\').to_ascii_lowercase();
    let mut parts: Vec<String> = current
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.trim_end_matches('\\').to_ascii_lowercase() != target_norm)
        .map(ToString::to_string)
        .collect();
    if add {
        parts.push(target);
    }
    let updated = parts.join(";");
    let updated_w = wide_null(&updated);
    let write_type = if reg_type == REG_SZ {
        REG_SZ
    } else {
        REG_EXPAND_SZ
    };

    let set_status = unsafe {
        RegSetValueExW(
            hkey,
            val_w.as_ptr(),
            0,
            write_type,
            updated_w.as_ptr().cast::<u8>(),
            (updated_w.len() * 2) as u32,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if set_status != NO_ERROR {
        bail!("RegSetValueExW(Path) failed with Win32 error {set_status}");
    }

    // Notify Explorer and running shells that Environment variables changed.
    let env_w = wide_null("Environment");
    let mut result: usize = 0;
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            env_w.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            5_000,
            &mut result,
        );
    }
    Ok(())
}

/// Write a standard Start Menu `.url` dashboard shortcut with the embedded `suzu.exe` icon
/// (zero `powershell.exe` / `WScript.Shell` COM shell-outs).
pub fn write_dashboard_shortcut(target_exe: &Path, shortcut_url: &Path) -> Result<()> {
    if let Some(parent) = shortcut_url.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let body = crate::install::windows::dashboard_url(target_exe);
    std::fs::write(shortcut_url, body)
        .with_context(|| format!("failed to write {}", shortcut_url.display()))?;
    Ok(())
}

#[cfg(test)]
mod status_tests {
    use super::*;
    #[test]
    fn only_confirmed_running_satisfies_start() {
        for state in [SERVICE_STOPPED, SERVICE_START_PENDING, SERVICE_STOP_PENDING] {
            assert!(wait_for_running(|| Ok(state), || {}).is_err());
        }
        assert!(wait_for_running(|| bail!("denied"), || panic!()).is_err());
        let mut replies = [SERVICE_START_PENDING, SERVICE_RUNNING].into_iter();
        assert_eq!(
            wait_for_running(|| Ok(replies.next().unwrap()), || {}).unwrap(),
            "RUNNING"
        );
    }
}
