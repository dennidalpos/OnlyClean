//! "Browse..." for the custom folder rules: the Windows folder picker
//! (IFileOpenDialog with FOS_PICKFOLDERS) called through its COM vtable, and
//! the rewrite of a path in the user's profile into a per-user variable.

use onlyclean_i18n::{pick, t};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};

const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_IFILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const SIGDN_FILESYSPATH: i32 = 0x8005_8000_u32 as i32;
/// HRESULT_FROM_WIN32(ERROR_CANCELLED): the user closed the dialog.
const CANCELLED: HRESULT = 0x8007_04C7_u32 as HRESULT;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as HRESULT;

// Vtable slots: IUnknown 0-2, IModalWindow::Show 3, IFileDialog from 4.
const RELEASE: usize = 2;
const SHOW: usize = 3;
const SET_OPTIONS: usize = 9;
const GET_OPTIONS: usize = 10;
const SET_TITLE: usize = 17;
const GET_RESULT: usize = 20;
// IShellItem: IUnknown 0-2, BindToHandler 3, GetParent 4, GetDisplayName 5.
const GET_DISPLAY_NAME: usize = 5;

/// The function at `slot` of the vtable of the COM object `obj`.
///
/// # Safety
/// `obj` must be a live COM interface pointer whose vtable has `slot`
/// with the signature `F`.
unsafe fn method<F: Copy>(obj: *mut c_void, slot: usize) -> F {
    // SAFETY: by the caller's contract.
    unsafe {
        let vtbl = *(obj as *const *const usize);
        std::mem::transmute_copy(&*vtbl.add(slot))
    }
}

/// Releases a COM object when dropped.
struct Com(*mut c_void);

impl Drop for Com {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a live interface pointer we own one reference to.
            unsafe {
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    method(self.0, RELEASE);
                release(self.0);
            }
        }
    }
}

/// Our window in front, as the owner of the dialog (null otherwise).
fn owner() -> HWND {
    // SAFETY: plain Win32 calls without pointers we keep.
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() {
            hwnd
        } else {
            std::ptr::null_mut()
        }
    }
}

fn check(hr: HRESULT, what: &str) -> Result<(), String> {
    if hr < 0 {
        Err(t!(
            "Selezione della cartella non riuscita ({what}: 0x{:08X})",
            "Folder picker failed ({what}: 0x{:08X})",
            hr as u32
        ))
    } else {
        Ok(())
    }
}

/// Shows the folder picker; `Ok(None)` when the user cancels.
pub fn pick_folder() -> Result<Option<String>, String> {
    // SAFETY: COM on this (UI) thread; every pointer comes from COM and is
    // released by `Com`, the path buffer is freed with CoTaskMemFree.
    unsafe {
        let init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        if init < 0 && init != RPC_E_CHANGED_MODE {
            check(init, "CoInitializeEx")?;
        }
        let result = pick_folder_com();
        if init >= 0 {
            CoUninitialize();
        }
        result
    }
}

unsafe fn pick_folder_com() -> Result<Option<String>, String> {
    // SAFETY: see pick_folder.
    unsafe {
        let mut raw: *mut c_void = std::ptr::null_mut();
        check(
            CoCreateInstance(
                &CLSID_FILE_OPEN_DIALOG,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IFILE_OPEN_DIALOG,
                &mut raw,
            ),
            "CoCreateInstance",
        )?;
        let dialog = Com(raw);

        let get_options: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT =
            method(dialog.0, GET_OPTIONS);
        let mut options = 0u32;
        check(get_options(dialog.0, &mut options), "GetOptions")?;
        let set_options: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
            method(dialog.0, SET_OPTIONS);
        check(
            set_options(dialog.0, options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM),
            "SetOptions",
        )?;
        let title: Vec<u16> =
            std::ffi::OsStr::new(pick("Cartella della regola", "Folder of the rule"))
                .encode_wide()
                .chain([0])
                .collect();
        let set_title: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT =
            method(dialog.0, SET_TITLE);
        set_title(dialog.0, title.as_ptr());

        let show: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT = method(dialog.0, SHOW);
        let hr = show(dialog.0, owner());
        if hr == CANCELLED {
            return Ok(None);
        }
        check(hr, "Show")?;

        let get_result: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            method(dialog.0, GET_RESULT);
        let mut item_raw: *mut c_void = std::ptr::null_mut();
        check(get_result(dialog.0, &mut item_raw), "GetResult")?;
        let item = Com(item_raw);
        let get_name: unsafe extern "system" fn(*mut c_void, i32, *mut PWSTR) -> HRESULT =
            method(item.0, GET_DISPLAY_NAME);
        let mut name: PWSTR = std::ptr::null_mut();
        check(
            get_name(item.0, SIGDN_FILESYSPATH, &mut name),
            "GetDisplayName",
        )?;
        let mut len = 0;
        while *name.add(len) != 0 {
            len += 1;
        }
        let path = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
        CoTaskMemFree(name as *const c_void);
        Ok(Some(path))
    }
}

/// Per-user variables a picked folder may start with, longest first is
/// chosen. `TEMP` is left out: it lives under `%LOCALAPPDATA%` anyway.
const PROFILE_VARS: [&str; 3] = ["LOCALAPPDATA", "APPDATA", "USERPROFILE"];

/// `path` written with the per-user variable whose folder contains it, so the
/// rule applies to every user; `None` when it is outside the profile.
pub fn portable_path(path: &str) -> Option<(String, &'static str)> {
    let vars: Vec<(&'static str, String)> = PROFILE_VARS
        .iter()
        .filter_map(|v| std::env::var(v).ok().map(|value| (*v, value)))
        .collect();
    portable_path_with(path, &vars)
}

fn portable_path_with(
    path: &str,
    vars: &[(&'static str, String)],
) -> Option<(String, &'static str)> {
    let lower = path.to_lowercase();
    vars.iter()
        .filter_map(|(name, value)| {
            let base = value.trim_end_matches('\\');
            if base.is_empty() {
                return None;
            }
            let base_lower = base.to_lowercase();
            let rest = lower.strip_prefix(&base_lower)?;
            // A whole folder name: "P:\Profiles\u1" must not match "P:\Profiles\u10".
            if !(rest.is_empty() || rest.starts_with('\\')) {
                return None;
            }
            Some((base.len(), *name))
        })
        .max_by_key(|(len, _)| *len)
        .and_then(|(len, name)| Some((format!("%{name}%{}", path.get(len..)?), name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vec<(&'static str, String)> {
        vec![
            ("LOCALAPPDATA", r"P:\Profiles\u1\AppData\Local".into()),
            ("APPDATA", r"P:\Profiles\u1\AppData\Roaming".into()),
            ("USERPROFILE", r"P:\Profiles\u1".into()),
        ]
    }

    #[test]
    fn profile_folders_become_variables() {
        assert_eq!(
            portable_path_with(r"P:\Profiles\u1\Downloads", &vars()),
            Some((r"%USERPROFILE%\Downloads".into(), "USERPROFILE"))
        );
        assert_eq!(
            portable_path_with(r"p:\profiles\u1\appdata\local\Temp\x", &vars()),
            Some((r"%LOCALAPPDATA%\Temp\x".into(), "LOCALAPPDATA"))
        );
        assert_eq!(
            portable_path_with(r"P:\Profiles\u1\AppData\Roaming\App", &vars()),
            Some((r"%APPDATA%\App".into(), "APPDATA"))
        );
        assert_eq!(
            portable_path_with(r"P:\Profiles\u1", &vars()),
            Some(("%USERPROFILE%".into(), "USERPROFILE"))
        );
    }

    #[test]
    fn other_folders_stay_as_they_are() {
        assert_eq!(
            portable_path_with(r"P:\Profiles\u10\Downloads", &vars()),
            None
        );
        assert_eq!(portable_path_with(r"D:\Data", &vars()), None);
        assert_eq!(portable_path_with(r"P:\Profiles\u1\Downloads", &[]), None);
    }
}
