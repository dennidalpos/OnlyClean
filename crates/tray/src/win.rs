//! Win32 pieces of the tray: single instance, UAC relaunch for
//! administrator-only requests, toast notifications, local time.

use onlyclean_i18n::{pick, t};
use onlyclean_ipc::{IpcError, Request, Response};
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// App User Model ID: groups the window with the Start menu shortcut and
/// names the toasts. The MSI registers it.
pub const APP_ID: &str = "DannyPerondi.OnlyClean";
const MUTEX_NAME: &str = r"Local\OnlyClean.Tray";
const OPEN_EVENT_NAME: &str = r"Local\OnlyClean.Tray.Open";

pub fn set_app_id() {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    let id = wide(APP_ID);
    // SAFETY: valid NUL-terminated string.
    unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
}

/// The first tray of this session keeps the mutex for its whole life and
/// gets an event that later launches signal to open the window.
pub enum Instance {
    First {
        open_event: usize,
    },
    /// Another tray runs; it was asked to open its window.
    Other,
}

pub fn single_instance() -> Instance {
    use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
    use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, SetEvent};
    // A debug tray on its own pipe (ONLYCLEAN_PIPE_NAME) is its own instance,
    // so it starts next to the installed tray.
    let suffix = onlyclean_ipc::dev_pipe_suffix()
        .map(|s| format!(".{s}"))
        .unwrap_or_default();
    let mutex_name = wide(format!("{MUTEX_NAME}{suffix}"));
    let event_name = wide(format!("{OPEN_EVENT_NAME}{suffix}"));
    // SAFETY: valid names; handles are kept (mutex, event) or closed.
    unsafe {
        let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr());
        let already = GetLastError() == ERROR_ALREADY_EXISTS;
        // Auto-reset event, created or opened by name.
        let event = CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr());
        if already {
            if !event.is_null() {
                SetEvent(event);
                CloseHandle(event);
            }
            if !mutex.is_null() {
                CloseHandle(mutex);
            }
            return Instance::Other;
        }
        // The mutex handle is intentionally leaked: it lives as long as the process.
        Instance::First {
            open_event: event as usize,
        }
    }
}

/// Blocks until another launch asks to open the window.
pub fn wait_open_request(event: usize) -> bool {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    // SAFETY: the event handle stays open for the life of the process.
    unsafe { WaitForSingleObject(event as HANDLE, INFINITE) == WAIT_OBJECT_0 }
}

// ---------------------------------------------------------------- UAC

/// Exit codes of the elevated helper (`--elevated <hex>`).
mod code {
    pub const OK: u32 = 0;
    pub const DENIED: u32 = 10;
    pub const SERVICE_ERROR: u32 = 11;
    pub const UNEXPECTED: u32 = 12;
    pub const BAD_REQUEST: u32 = 13;
    pub const NOT_RUNNING: u32 = 20;
    pub const TIMEOUT: u32 = 21;
    pub const UNTRUSTED: u32 = 22;
    pub const IPC: u32 = 23;
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Only these requests may go through the elevated helper.
fn elevatable(request: &Request) -> bool {
    matches!(
        request,
        Request::SetConfig { .. }
            | Request::Pause { .. }
            | Request::Resume
            | Request::Cancel
            | Request::RegistryClean { .. }
            | Request::RegistryRestore { .. }
    )
}

/// Runs in the elevated copy: sends one request and reports by exit code.
/// The request travels on the command line (shown by UAC under "details"),
/// not in a file another process could swap before the elevated copy reads it.
pub fn elevated_helper(hex: &str) -> u32 {
    let Some(request) = from_hex(hex).and_then(|b| serde_json::from_slice::<Request>(&b).ok())
    else {
        return code::BAD_REQUEST;
    };
    if !elevatable(&request) {
        return code::BAD_REQUEST;
    }
    match onlyclean_ipc::call(&request) {
        Ok(Response::Ok | Response::RegistryRestored { .. }) => code::OK,
        Ok(Response::RegistryCleaned(r)) if r.failed.is_empty() => code::OK,
        Ok(Response::RegistryCleaned(_)) => code::SERVICE_ERROR,
        Ok(Response::Denied { .. }) => code::DENIED,
        Ok(Response::Error { .. }) => code::SERVICE_ERROR,
        Ok(_) => code::UNEXPECTED,
        Err(IpcError::NotRunning) => code::NOT_RUNNING,
        Err(IpcError::Timeout) => code::TIMEOUT,
        Err(IpcError::Untrusted(_)) => code::UNTRUSTED,
        Err(_) => code::IPC,
    }
}

/// Starts this program elevated ("Esegui come amministratore") for one
/// administrator-only request and waits for it.
pub fn run_elevated(request: &Request) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_CANCELLED;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    if !elevatable(request) {
        return Err(pick("richiesta non consentita", "request not allowed").into());
    }
    let json = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    // Hex doubles it; a command line holds 32767 characters.
    if json.len() > 14_000 {
        return Err(pick(
            "troppe voci singole per una sola conferma di amministratore: \
             seleziona tutte le voci di una categoria (viaggia come categoria) \
             oppure meno voci alla volta",
            "too many single entries for one administrator confirmation: \
             select every entry of a category (it travels as a category) \
             or fewer entries at a time",
        )
        .into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let file = wide(exe.as_os_str());
    let verb = wide("runas");
    let mut params = format!("--elevated {}", to_hex(&json));
    if let Some(name) = onlyclean_ipc::dev_pipe_suffix() {
        params.push_str(&format!(" --pipe {name}"));
    }
    let params = wide(params);
    // SAFETY: all strings outlive the call; the process handle is closed.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            return Err(if GetLastError() == ERROR_CANCELLED {
                pick(
                    "operazione annullata: la conferma di amministratore è stata rifiutata",
                    "cancelled: the administrator confirmation was declined",
                )
                .into()
            } else {
                t!(
                    "impossibile avviare come amministratore: {}",
                    "cannot start as administrator: {}",
                    std::io::Error::last_os_error()
                )
            });
        }
        if info.hProcess.is_null() {
            return Err(pick(
                "processo amministratore non avviato",
                "administrator process not started",
            )
            .into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut exit = 0u32;
        GetExitCodeProcess(info.hProcess, &mut exit);
        CloseHandle(info.hProcess);
        match exit {
            code::OK => Ok(()),
            code::DENIED => Err(pick(
                "il servizio ha rifiutato la richiesta",
                "the service refused the request",
            )
            .into()),
            code::SERVICE_ERROR => Err(pick(
                "il servizio ha segnalato un errore (vedi il log del servizio)",
                "the service reported an error (see the service log)",
            )
            .into()),
            code::NOT_RUNNING => Err(pick(
                "il servizio OnlyClean non è in esecuzione",
                "the OnlyClean service is not running",
            )
            .into()),
            code::TIMEOUT => Err(pick(
                "il servizio OnlyClean non risponde",
                "the OnlyClean service does not answer",
            )
            .into()),
            code::UNTRUSTED => Err(pick(
                "la pipe OnlyClean non è del servizio: richiesta non inviata",
                "the OnlyClean pipe does not belong to the service: request not sent",
            )
            .into()),
            code::BAD_REQUEST => Err(pick("richiesta non valida", "invalid request").into()),
            other => Err(t!(
                "errore di comunicazione con il servizio (codice {other})",
                "error talking to the service (code {other})"
            )),
        }
    }
}

// ---------------------------------------------------------------- toasts

/// A Windows notification. Uses the OnlyClean identity when the MSI
/// registered it, otherwise the PowerShell one (development builds).
pub fn toast(title: &str, text: &str) {
    use tauri_winrt_notification::Toast;
    let key = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
    let registered = [
        winreg::enums::HKEY_CURRENT_USER,
        winreg::enums::HKEY_LOCAL_MACHINE,
    ]
    .into_iter()
    .any(|root| winreg::RegKey::predef(root).open_subkey(&key).is_ok());
    let app_id = if registered {
        APP_ID
    } else {
        Toast::POWERSHELL_APP_ID
    };
    let _ = Toast::new(app_id).title(title).text1(text).show();
}

// ---------------------------------------------------------------- time

/// Unix seconds as local date and time, e.g. "11/12/2026 08:15".
pub fn local_time(secs: u64) -> String {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // FILETIME counts 100 ns since 1601-01-01.
    let ft = secs
        .saturating_add(11_644_473_600)
        .saturating_mul(10_000_000);
    let ft = FILETIME {
        dwLowDateTime: ft as u32,
        dwHighDateTime: (ft >> 32) as u32,
    };
    // SAFETY: plain value conversions with valid pointers.
    unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        let mut local: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return onlyclean_core::report::format_utc(secs);
        }
        format!(
            "{:02}/{:02}/{} {:02}:{:02}",
            local.wDay, local.wMonth, local.wYear, local.wHour, local.wMinute
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let req = Request::Pause { hours: 24 };
        let json = serde_json::to_vec(&req).unwrap();
        let back: Request = serde_json::from_slice(&from_hex(&to_hex(&json)).unwrap()).unwrap();
        assert_eq!(back, req);
        assert!(from_hex("abc").is_none());
        assert!(from_hex("zz").is_none());
    }

    #[test]
    fn helper_accepts_only_admin_requests() {
        assert!(elevatable(&Request::Resume));
        assert!(!elevatable(&Request::Status));
        assert!(!elevatable(&Request::Clean(Default::default())));
        let clean = to_hex(&serde_json::to_vec(&Request::Clean(Default::default())).unwrap());
        assert_eq!(elevated_helper(&clean), code::BAD_REQUEST);
        assert_eq!(elevated_helper("not hex"), code::BAD_REQUEST);
    }

    #[test]
    fn local_time_has_date_and_time() {
        let s = local_time(1_765_000_000);
        assert_eq!(s.len(), 16, "{s}");
        assert!(s.contains("/2025"), "{s}");
    }
}
