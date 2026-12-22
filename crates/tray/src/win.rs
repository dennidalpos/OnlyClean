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
    // Digits only: from_str_radix alone would also take a sign ("+f").
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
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

/// The account is an administrator but this process runs with its limited
/// token (UAC on, not "Run as administrator"): elevation needs only a
/// confirmation, no other account.
pub fn is_limited_admin() -> bool {
    use std::sync::OnceLock;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType,
        TokenElevationTypeLimited,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    static LIMITED: OnceLock<bool> = OnceLock::new();
    *LIMITED.get_or_init(|| {
        // SAFETY: the token handle is closed; the buffer has the size passed.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut kind: TOKEN_ELEVATION_TYPE = 0;
            let mut len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevationType,
                (&mut kind as *mut TOKEN_ELEVATION_TYPE).cast(),
                size_of::<TOKEN_ELEVATION_TYPE>() as u32,
                &mut len,
            );
            CloseHandle(token);
            ok != 0 && kind == TokenElevationTypeLimited
        }
    })
}

/// Pending settings carried to the elevated window, as hex of their JSON.
pub fn config_from_hex(hex: &str) -> Option<onlyclean_core::Config> {
    from_hex(hex).and_then(|b| serde_json::from_slice(&b).ok())
}

/// Largest JSON that still fits a command line once in hex (32767 characters).
const MAX_JSON_ON_COMMAND_LINE: usize = 14_000;

/// `ShellExecuteExW` with the "runas" verb: the UAC prompt, then this
/// program elevated with `params`. Returns its process handle if asked.
fn runas(params: &str, show: i32, keep_process: bool) -> Result<HANDLE, String> {
    use windows_sys::Win32::Foundation::ERROR_CANCELLED;
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let file = wide(exe.as_os_str());
    let verb = wide("runas");
    let mut params = params.to_string();
    if let Some(name) = onlyclean_ipc::dev_pipe_suffix() {
        params.push_str(&format!(" --pipe {name}"));
    }
    let params = wide(params);
    // SAFETY: all strings outlive the call.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOASYNC
            | if keep_process {
                SEE_MASK_NOCLOSEPROCESS
            } else {
                0
            };
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = show;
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
        Ok(info.hProcess)
    }
}

/// Opens the settings window elevated (UAC), on page `page`, with the
/// pending settings `work` if any. Does not wait for it.
pub fn open_admin_window(page: i32, work: Option<&onlyclean_core::Config>) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let carried = match work {
        Some(config) => {
            let json = serde_json::to_vec(config).map_err(|e| e.to_string())?;
            if json.len() > MAX_JSON_ON_COMMAND_LINE {
                return Err(pick(
                    "le modifiche non salvate sono troppe da portare nella finestra di \
                     amministratore: salvale o scartale, poi premi di nuovo Sblocca impostazioni",
                    "the unsaved changes are too many to carry to the administrator \
                     window: save or discard them, then press Unlock settings again",
                )
                .into());
            }
            to_hex(&json)
        }
        None => "-".into(),
    };
    runas(
        &format!("--admin-window {page} {carried}"),
        SW_SHOWNORMAL,
        false,
    )
    .map(|_| ())
}

/// The UAC shield of Windows (stock icon), as RGBA pixels and side length.
pub fn shield_icon() -> Option<(Vec<u8>, u32)> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
        GetDIBits, GetObjectW, ReleaseDC,
    };
    use windows_sys::Win32::UI::Shell::{
        SHGSI_ICON, SHGetStockIconInfo, SHSTOCKICONINFO, SIID_SHIELD,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};
    // SAFETY: every handle obtained here is released before returning;
    // buffers have the sizes passed.
    unsafe {
        let mut sii: SHSTOCKICONINFO = std::mem::zeroed();
        sii.cbSize = size_of::<SHSTOCKICONINFO>() as u32;
        if SHGetStockIconInfo(SIID_SHIELD, SHGSI_ICON, &mut sii) < 0 || sii.hIcon.is_null() {
            return None;
        }
        let mut info: ICONINFO = std::mem::zeroed();
        let got = GetIconInfo(sii.hIcon, &mut info) != 0;
        DestroyIcon(sii.hIcon);
        if !got {
            return None;
        }
        let mut pixels = None;
        let mut bm: BITMAP = std::mem::zeroed();
        if !info.hbmColor.is_null()
            && GetObjectW(
                info.hbmColor,
                size_of::<BITMAP>() as i32,
                (&mut bm as *mut BITMAP).cast(),
            ) != 0
            && bm.bmWidth > 0
            && bm.bmWidth == bm.bmHeight
        {
            let side = bm.bmWidth;
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: side,
                biHeight: -side, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut buf = vec![0u8; (side * side * 4) as usize];
            let dc = GetDC(std::ptr::null_mut());
            let lines = GetDIBits(
                dc,
                info.hbmColor,
                0,
                side as u32,
                buf.as_mut_ptr().cast(),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            ReleaseDC(std::ptr::null_mut(), dc);
            // BGRA -> RGBA. Without any alpha (not expected from the stock
            // shield) the image would be blank: go without the shield.
            if lines == side && buf.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
                for p in buf.as_chunks_mut::<4>().0 {
                    p.swap(0, 2);
                }
                pixels = Some((buf, side as u32));
            }
        }
        if !info.hbmColor.is_null() {
            DeleteObject(info.hbmColor);
        }
        if !info.hbmMask.is_null() {
            DeleteObject(info.hbmMask);
        }
        pixels
    }
}

/// Starts this program elevated ("Esegui come amministratore") for one
/// administrator-only request and waits for it.
pub fn run_elevated(request: &Request) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    if !elevatable(request) {
        return Err(pick("richiesta non consentita", "request not allowed").into());
    }
    let json = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    // Hex doubles it; a command line holds 32767 characters.
    if json.len() > MAX_JSON_ON_COMMAND_LINE {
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
    let process = runas(&format!("--elevated {}", to_hex(&json)), SW_HIDE, true)?;
    if process.is_null() {
        return Err(pick(
            "processo amministratore non avviato",
            "administrator process not started",
        )
        .into());
    }
    // SAFETY: a valid process handle, closed after use.
    unsafe {
        WaitForSingleObject(process, INFINITE);
        let mut exit = 0u32;
        GetExitCodeProcess(process, &mut exit);
        CloseHandle(process);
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

// ---------------------------------------------------------------- recycle bin

/// Makes the desktop's recycle bin icon match its content. The service
/// empties the bin file by file from its own session, so Explorer is not told
/// and would show it full until the user opens it.
pub fn refresh_recycle_bin_icon() {
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
    };
    #[link(name = "shell32", kind = "raw-dylib")]
    unsafe extern "system" {
        /// Not in windows-sys.
        fn SHUpdateRecycleBinIcon();
    }
    // On its own thread: it reads the bin of every drive, and one that is
    // asleep would hold the window.
    std::thread::spawn(|| {
        // SAFETY: COM is released only if this thread initialised it; the
        // shell call takes no arguments.
        unsafe {
            let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            SHUpdateRecycleBinIcon();
            if com >= 0 {
                CoUninitialize();
            }
        }
    });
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
        assert!(from_hex("+f").is_none());
        assert!(from_hex("-0").is_none());
        assert!(from_hex("0f+f").is_none());
        assert!(from_hex("àa").is_none());
        assert_eq!(from_hex("0Ff0"), Some(vec![0x0f, 0xf0]));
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
    fn pending_settings_round_trip() {
        let mut config = onlyclean_core::Config::default();
        config.providers.insert("windows_temp".into(), false);
        let hex = to_hex(&serde_json::to_vec(&config).unwrap());
        assert_eq!(config_from_hex(&hex), Some(config));
        // "-" means nothing carried; garbage is ignored, not shown.
        assert_eq!(config_from_hex("-"), None);
        assert_eq!(config_from_hex("7b7d7"), None);
    }

    #[test]
    fn too_many_pending_settings_are_refused_before_uac() {
        let mut config = onlyclean_core::Config::default();
        let rule: onlyclean_core::CustomRule =
            serde_json::from_value(serde_json::json!({"name": "x", "path": "C:\\Logs"})).unwrap();
        config.custom_rules = (0..2000)
            .map(|i| onlyclean_core::CustomRule {
                name: format!("rule {i}"),
                ..rule.clone()
            })
            .collect();
        assert!(serde_json::to_vec(&config).unwrap().len() > MAX_JSON_ON_COMMAND_LINE);
        // Returns before ShellExecuteExW: no UAC prompt in a test run.
        assert!(open_admin_window(2, Some(&config)).is_err());
    }

    #[test]
    fn local_time_has_date_and_time() {
        let s = local_time(1_765_000_000);
        assert_eq!(s.len(), 16, "{s}");
        assert!(s.contains("/2025"), "{s}");
    }
}
