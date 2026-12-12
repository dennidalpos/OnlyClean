//! Thin wrappers around the Win32 calls the engine needs.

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
    let p = wide(path.as_os_str());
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
        Err(std::io::Error::other(format!(
            "SHFileOperation ha restituito {rc:#x}"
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

/// Groups every interactive user belongs to.
const NON_ADMIN_GROUPS: [&str; 4] = ["S-1-1-0", "S-1-5-11", "S-1-5-32-545", "S-1-5-4"];

/// Owners that are not ordinary users.
const TRUSTED_OWNERS: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

/// True unless every component of `path` (drive root to the file) is plain
/// (no link), owned by SYSTEM, Administrators or TrustedInstaller, and gives
/// ordinary users no right to delete, rename or re-permission it. A delete
/// scheduled for the next restart goes by path, so it is only safe when no
/// one but an administrator could change that path meanwhile.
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

/// Owner trusted and no replace right for the non-admin groups.
fn protected_object(path: &Path) -> bool {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSidToSidW, GetEffectiveRightsFromAclW,
        GetNamedSecurityInfoW, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSID,
    };
    let w = wide(path.as_os_str());
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: valid out-pointers; `owner` and `dacl` point into `sd`, freed
    // with LocalFree at the end; each SID made from a string is freed too.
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
        let mut ok = !dacl.is_null(); // a null DACL grants everything
        let mut s: *mut u16 = std::ptr::null_mut();
        if ok && ConvertSidToStringSidW(owner, &mut s) != 0 {
            let n = (0..).take_while(|&i| *s.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
            LocalFree(s.cast());
            ok = TRUSTED_OWNERS.contains(&sid.as_str());
        } else {
            ok = false;
        }
        for group in NON_ADMIN_GROUPS {
            if !ok {
                break;
            }
            let gw = wide(OsStr::new(group));
            let mut sid: PSID = std::ptr::null_mut();
            if ConvertStringSidToSidW(gw.as_ptr(), &mut sid) == 0 {
                ok = false;
                break;
            }
            let trustee = TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: 0,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: sid.cast(),
            };
            let mut mask = 0u32;
            let rc = GetEffectiveRightsFromAclW(dacl, &trustee, &mut mask);
            LocalFree(sid);
            ok = rc == 0 && mask & REPLACE_RIGHTS == 0;
        }
        LocalFree(sd);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
