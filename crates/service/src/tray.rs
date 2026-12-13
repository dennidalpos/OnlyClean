//! Tray restart after an install or upgrade.
//!
//! The installer force-closes `onlyclean-tray.exe` in every session (a
//! silent upgrade by GPO runs as LocalSystem, with users logged on). On its
//! first start with a new version the service waits for the Windows
//! Installer transaction to end, then starts the tray again, unelevated, in
//! every user session where it is not running. A tray that started before
//! the service survived the installer and is replaced. Once per installed
//! package (ProductCode), so a reboot or a service restart does nothing.

use crate::app::App;
use crate::log;
use crate::win::{Handle, wide};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};

const TRAY_EXE: &str = "onlyclean-tray.exe";
/// How long to wait for the installer to finish before giving up.
const INSTALLER_WAIT: Duration = Duration::from_secs(15 * 60);

/// Runs on its own thread at service start.
pub fn restart_after_upgrade(app: &App) {
    let id = install_id();
    if !app.tray_restart_due(&id) {
        return;
    }
    let deadline = Instant::now() + INSTALLER_WAIT;
    while installer_busy() {
        if app.cancel.load(Ordering::SeqCst) {
            return;
        }
        if Instant::now() >= deadline {
            log::warn("installazione di Windows Installer ancora in corso: tray non riavviata");
            return;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    // A short pause so the trays closed by the installer are fully gone.
    std::thread::sleep(Duration::from_secs(2));
    if app.cancel.load(Ordering::SeqCst) {
        return;
    }
    let Some(exe) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(TRAY_EXE)))
        .filter(|p| p.is_file())
    else {
        log::warn("onlyclean-tray.exe non trovato accanto al servizio: tray non riavviata");
        app.mark_tray_restarted(&id);
        return;
    };
    let sessions = user_sessions();
    let trays = trays();
    log::info(&format!(
        "riavvio della tray dopo l'installazione: sessioni {sessions:?}, tray attive {:?}",
        trays
            .iter()
            .map(|t| (t.session, t.pid, t.stale))
            .collect::<Vec<_>>()
    ));
    // A tray older than this service survived the installer: it runs the
    // previous version (or holds its files), so it is replaced.
    let stale = trays.iter().filter(|t| t.stale).count();
    for tray in trays.iter().filter(|t| t.stale) {
        match terminate(tray.pid) {
            Ok(()) => log::info(&format!(
                "tray della versione precedente chiusa (pid {}, sessione {})",
                tray.pid, tray.session
            )),
            Err(e) => log::warn(&format!(
                "impossibile chiudere la tray precedente (pid {}, sessione {}): {e}",
                tray.pid, tray.session
            )),
        }
    }
    if stale > 0 {
        // Let the closed trays release their single-instance mutex.
        std::thread::sleep(Duration::from_secs(1));
    }
    for session in sessions {
        if trays.iter().any(|t| t.session == session && !t.stale) {
            log::info(&format!("tray già attiva nella sessione {session}"));
            continue;
        }
        match start_in_session(session, &exe) {
            Ok(()) => log::info(&format!("tray avviata nella sessione {session}")),
            Err(e) => log::warn(&format!(
                "impossibile avviare la tray nella sessione {session}: {e}"
            )),
        }
    }
    app.mark_tray_restarted(&id);
}

/// The installed package: its ProductCode (new with every MSI build, written
/// by the installer), or the version when it is missing.
fn install_id() -> String {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\OnlyClean")
        .and_then(|k| k.get_value::<String, _>("ProductCode"))
        .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into())
}

/// True while a Windows Installer transaction holds its global mutex.
fn installer_busy() -> bool {
    use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let name = wide(r"Global\_MSIExecute");
    // SAFETY: valid name; the handle, if any, is closed by `Handle`.
    let h = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) };
    if h.is_null() {
        return false;
    }
    drop(Handle(h));
    true
}

/// Sessions other than 0 (needs LocalSystem to have a user token).
fn user_sessions() -> Vec<u32> {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_SESSION_INFOW, WTSEnumerateSessionsW, WTSFreeMemory,
    };
    let mut sessions: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: the list is freed with WTSFreeMemory after copying the ids.
    unsafe {
        if WTSEnumerateSessionsW(std::ptr::null_mut(), 0, 1, &mut sessions, &mut count) == 0 {
            return Vec::new();
        }
        let ids = std::slice::from_raw_parts(sessions, count as usize)
            .iter()
            .map(|s| s.SessionId)
            .filter(|&id| id != 0)
            .collect();
        WTSFreeMemory(sessions.cast());
        ids
    }
}

/// A running tray process.
struct Tray {
    pid: u32,
    session: u32,
    /// Started before this service: left over from the previous version.
    stale: bool,
}

/// Creation time of a process (FILETIME as u64), if it can be read.
fn started_at(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is closed by `Handle`; out-pointers are valid.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let h = Handle(h);
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        if GetProcessTimes(h.0, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
            return None;
        }
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

fn terminate(pid: u32) -> std::io::Result<()> {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: the handle is closed by `Handle`.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let h = Handle(h);
        if TerminateProcess(h.0, 0) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Running tray processes.
fn trays() -> Vec<Tray> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let service_start = started_at(std::process::id());
    let mut found = Vec::new();
    // SAFETY: the snapshot handle is closed by `Handle`; the entry is
    // initialised with its size as the API requires.
    unsafe {
        let snap: HANDLE = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return found;
        }
        let snap = Handle(snap);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap.0, &mut entry);
        while ok != 0 {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let mut session = 0u32;
            if name.eq_ignore_ascii_case(TRAY_EXE)
                && ProcessIdToSessionId(entry.th32ProcessID, &mut session) != 0
            {
                let pid = entry.th32ProcessID;
                let stale = matches!(
                    (started_at(pid), service_start),
                    (Some(tray), Some(service)) if tray < service
                );
                found.push(Tray {
                    pid,
                    session,
                    stale,
                });
            }
            ok = Process32NextW(snap.0, &mut entry);
        }
    }
    found
}

/// Starts the tray with the token of the user logged on in `session`
/// (the limited token for administrators under UAC).
fn start_in_session(session: u32, exe: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
    use windows_sys::Win32::System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    let app_name = wide(exe);
    let mut command = wide(format!("\"{}\"", exe.display()));
    let dir = exe.parent().map(wide);
    let mut desktop = wide(r"winsta0\default");
    // SAFETY: valid out-pointers; the token, environment block and process
    // handles are released before returning; `command` is writable as
    // CreateProcessAsUserW requires.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if WTSQueryUserToken(session, &mut token) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let token = Handle(token);
        let mut env: *mut std::ffi::c_void = std::ptr::null_mut();
        if CreateEnvironmentBlock(&mut env, token.0, 0) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desktop.as_mut_ptr();
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessAsUserW(
            token.0,
            app_name.as_ptr(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_UNICODE_ENVIRONMENT,
            env,
            dir.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            &si,
            &mut pi,
        );
        let err = std::io::Error::last_os_error();
        DestroyEnvironmentBlock(env);
        if ok == 0 {
            return Err(err);
        }
        drop(Handle(pi.hThread));
        drop(Handle(pi.hProcess));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_session_is_listed() {
        use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        let mut session = 0u32;
        // SAFETY: valid out-pointer.
        assert_ne!(
            unsafe { ProcessIdToSessionId(std::process::id(), &mut session) },
            0
        );
        if session != 0 {
            assert!(user_sessions().contains(&session));
        }
        // Readable without privileges for our own processes.
        assert!(started_at(std::process::id()).is_some());
    }
}
