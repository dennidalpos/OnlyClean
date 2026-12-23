//! Thin wrappers around the Win32 calls the engine needs.

use crate::handle::wide_verbatim;
use std::ffi::OsStr;
use std::fs::Metadata;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Symlinks, junctions, mount points and cloud placeholders (OneDrive...):
/// never followed and never deleted, so a link can never lead us elsewhere.
pub fn is_reparse_point(meta: &Metadata) -> bool {
    let a = meta.file_attributes();
    a & (FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
}

pub fn is_readonly(meta: &Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_READONLY != 0
}

/// True when the process runs elevated (administrator or LocalSystem).
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: plain Win32 calls with valid out-pointers; the token is closed.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

/// Asks Windows to delete a file at the next restart (needs elevation).
pub fn delete_on_reboot(path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    let p = wide_verbatim(path);
    // SAFETY: `p` is a NUL-terminated wide string that outlives the call.
    let ok = unsafe { MoveFileExW(p.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Root folders (`C:\`, `D:\`, ...) of the fixed disks.
pub fn fixed_drives() -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| PathBuf::from(format!("{}:\\", (b'A' + i) as char)))
        .filter(|root| {
            let w = wide(root.as_os_str());
            // SAFETY: NUL-terminated wide string.
            unsafe { GetDriveTypeW(w.as_ptr()) == DRIVE_FIXED }
        })
        .collect()
}

/// (free bytes available to the caller, total bytes) of the volume of `path`.
pub fn free_space(path: &Path) -> Option<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let w = wide(path.as_os_str());
    let (mut free, mut total, mut total_free) = (0u64, 0u64, 0u64);
    // SAFETY: valid string and out-pointers.
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, &mut total_free) };
    (ok != 0).then_some((free, total))
}

/// Size and item count of the current user's recycle bin (all drives).
pub fn recycle_bin_query() -> Option<(u64, u64)> {
    use windows_sys::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    // SAFETY: null root means all drives; `info` is a valid out-pointer.
    let hr = unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) };
    (hr >= 0).then(|| (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64))
}

/// Empties the current user's recycle bin on every drive, without UI.
pub fn recycle_bin_empty() -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::{
        SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW,
    };
    // SAFETY: null window and root are documented as valid.
    let hr = unsafe {
        SHEmptyRecycleBinW(
            std::ptr::null_mut(),
            std::ptr::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )
    };
    // E_UNEXPECTED (0x8000FFFF) is returned when the bin is already empty.
    if hr >= 0 || hr as u32 == 0x8000_FFFF {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(hr))
    }
}

/// Moves one file to the recycle bin of the account running the process.
pub fn send_to_recycle_bin(path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };
    // pFrom is a list of NUL-terminated strings ending with an extra NUL.
    let mut from = wide(path.as_os_str());
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as _,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // SAFETY: `op` and `from` are valid for the duration of the call.
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc == 0 && op.fAnyOperationsAborted == 0 {
        Ok(())
    } else {
        Err(std::io::Error::other(onlyclean_i18n::t!(
            "SHFileOperation ha restituito {rc:#x}",
            "SHFileOperation returned {rc:#x}"
        )))
    }
}

/// Whether a Windows service is anything but stopped (running, starting,
/// stopping, paused). `None` when it does not exist or cannot be queried.
pub fn service_active(name: &str) -> Option<bool> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
        SERVICE_QUERY_STATUS, SERVICE_STATUS, SERVICE_STOPPED,
    };
    let name = wide(OsStr::new(name));
    // SAFETY: handles are checked and closed; buffers are valid.
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return None;
        }
        let svc = OpenServiceW(scm, name.as_ptr(), SERVICE_QUERY_STATUS);
        let result = if svc.is_null() {
            None
        } else {
            let mut status: SERVICE_STATUS = std::mem::zeroed();
            let ok = QueryServiceStatus(svc, &mut status) != 0;
            CloseServiceHandle(svc);
            ok.then_some(status.dwCurrentState != SERVICE_STOPPED)
        };
        CloseServiceHandle(scm);
        result
    }
}

/// Rights that let someone delete, rename or re-permission an object (or,
/// on a folder, delete what is inside it).
const REPLACE_RIGHTS: u32 = 0x0001_0000 // DELETE
    | 0x0004_0000 // WRITE_DAC
    | 0x0008_0000 // WRITE_OWNER
    | 0x0000_0040 // FILE_DELETE_CHILD
    | 0x1000_0000 // GENERIC_ALL
    | 0x4000_0000; // GENERIC_WRITE

/// The only accounts allowed to own, delete or re-permission a component of
/// a path deleted at restart: SYSTEM, Administrators, TrustedInstaller.
const TRUSTED_SIDS: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

/// True unless every component of `path` (drive root to the file) is plain
/// (no link), owned by SYSTEM, Administrators or TrustedInstaller, and no
/// one else is granted the right to delete, rename or re-permission it. A
/// delete scheduled for the next restart goes by path, so it is only safe
/// when no one but an administrator could change that path meanwhile.
pub fn replaceable_by_users(path: &Path) -> bool {
    let mut chain: Vec<&Path> = path.ancestors().collect();
    chain.reverse();
    chain.iter().any(|p| {
        let is_root = p.parent().is_none();
        (!is_root
            && std::fs::symlink_metadata(p)
                .map(|m| is_reparse_point(&m))
                .unwrap_or(true))
            || !protected_object(p)
    })
}

/// SID as a string (`S-1-5-...`).
///
/// # Safety
/// `sid` must point to a valid SID.
unsafe fn sid_string(sid: *mut std::ffi::c_void) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: valid SID per the contract; the string is freed after copying.
    unsafe {
        if ConvertSidToStringSidW(sid, &mut s) == 0 {
            return None;
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Some(out)
    }
}

/// The owner of a file or folder, as a SID string.
pub fn owner_sid(path: &Path) -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{OWNER_SECURITY_INFORMATION, PSID};
    let w = wide(path.as_os_str());
    let mut owner: PSID = std::ptr::null_mut();
    let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: valid out-pointers; `owner` points into `sd`, freed after use.
    unsafe {
        let rc = GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
        let sid = sid_string(owner);
        LocalFree(sd);
        sid.ok_or_else(|| std::io::Error::other("ConvertSidToStringSid"))
    }
}

/// SYSTEM, Administrators or TrustedInstaller.
pub fn is_trusted_sid(sid: &str) -> bool {
    TRUSTED_SIDS.contains(&sid)
}

/// Owner trusted, and no allow entry that applies to the object itself
/// grants a replace right to anyone but the trusted accounts.
fn protected_object(path: &Path) -> bool {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, OWNER_SECURITY_INFORMATION, PSID,
    };
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x0;
    const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 0x9;
    const INHERIT_ONLY_ACE: u8 = 0x8;
    let w = wide_verbatim(path);
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: valid out-pointers; `owner`, `dacl` and the ACEs point into
    // `sd`, which is freed with LocalFree once we are done with them.
    unsafe {
        if GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        ) != 0
        {
            return false;
        }
        let trusted =
            |sid: PSID| sid_string(sid).is_some_and(|s| TRUSTED_SIDS.contains(&s.as_str()));
        // A null DACL grants everything to everyone.
        let mut ok = !dacl.is_null() && trusted(owner);
        let mut info: ACL_SIZE_INFORMATION = std::mem::zeroed();
        if ok
            && GetAclInformation(
                dacl,
                (&raw mut info).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            ) == 0
        {
            ok = false;
        }
        let mut i = 0;
        while ok && i < info.AceCount {
            let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(dacl, i, &mut ace) == 0 {
                ok = false;
                break;
            }
            let entry = &*(ace as *const ACCESS_ALLOWED_ACE);
            let kind = entry.Header.AceType;
            let applies = entry.Header.AceFlags & INHERIT_ONLY_ACE == 0;
            if applies
                && (kind == ACCESS_ALLOWED_ACE_TYPE || kind == ACCESS_ALLOWED_CALLBACK_ACE_TYPE)
                && entry.Mask & REPLACE_RIGHTS != 0
                && !trusted((&raw const entry.SidStart).cast_mut().cast())
            {
                ok = false;
            }
            i += 1;
        }
        LocalFree(sd);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_of_a_new_file_is_this_account_or_administrators() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, b"x").unwrap();
        let owner = owner_sid(&file).unwrap();
        let me = crate::impersonate::process_user_sid().unwrap();
        assert!(me.starts_with("S-1-"), "{me}");
        // Elevated, new files belong to Administrators.
        assert!(owner == me || is_trusted_sid(&owner), "{owner} vs {me}");
        let windir = std::env::var_os("WINDIR").unwrap();
        let kernel = Path::new(&windir).join("System32").join("kernel32.dll");
        assert!(is_trusted_sid(&owner_sid(&kernel).unwrap()));
        let missing = owner_sid(&tmp.path().join("missing.toml")).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn user_folders_are_replaceable_system_files_are_not() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.tmp");
        std::fs::write(&file, b"x").unwrap();
        assert!(replaceable_by_users(&file), "a file in the user's Temp");
        let windir = std::env::var_os("WINDIR").unwrap();
        let kernel = Path::new(&windir).join("System32").join("kernel32.dll");
        assert!(!replaceable_by_users(&kernel), "{}", kernel.display());
    }
}
