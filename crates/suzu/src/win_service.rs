//! Native Windows Service Control Manager (SCM) entrypoint for `suzu serve --service`.
//!
//! Uses the existing `windows-sys` dependency directly — zero extra crates, zero wrapper
//! scripts, and zero console windows. When started by SCM, reports `START_PENDING`,
//! transitions to `RUNNING` once the loopback HTTP listener is bound, and translates
//! `SERVICE_CONTROL_STOP` / `SERVICE_CONTROL_SHUTDOWN` into a graceful shutdown signal
//! so serial devices receive `bye` cleanly.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Result, bail};
use tokio::sync::watch;
use windows_sys::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT,
    ERROR_SERVICE_SPECIFIC_ERROR, GetLastError, NO_ERROR,
};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};

pub const SERVICE_NAME: &str = "Suzu";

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
                report_status(handle, SERVICE_STOP_PENDING, 0, NO_ERROR, 0, 1, 5_000);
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
