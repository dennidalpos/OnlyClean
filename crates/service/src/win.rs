//! Win32 helpers used only by the service: security descriptors, pipe
//! caller identity, session users, folder ACLs and uptime.

use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: `p` is a NUL-terminated string returned by Windows.
    unsafe {
        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

/// A security descriptor parsed from SDDL, freed on drop.
pub struct SecurityDescriptor(*mut c_void);

// SAFETY: the descriptor is immutable after creation and only read by Win32.
unsafe impl Send for SecurityDescriptor {}
unsafe impl Sync for SecurityDescriptor {}

impl SecurityDescriptor {
    pub fn from_sddl(sddl: &str) -> std::io::Result<SecurityDescriptor> {
        use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
        let w = wide(sddl);
        let mut sd: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid string and out-pointer; SDDL_REVISION_1 = 1.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w.as_ptr(),
                1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(SecurityDescriptor(sd))
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptor... with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

/// Owned kernel handle.
pub struct Handle(pub HANDLE);

// SAFETY: kernel handles are process-wide and usable from any thread; the
// owner is moved, never shared.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: we own the handle.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn sid_to_string(sid: *mut c_void) -> Option<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is a valid SID; the string is freed with LocalFree.
    unsafe {
        if ConvertSidToStringSidW(sid, &mut s) == 0 {
            return None;
        }
        let out = from_wide_ptr(s);
        LocalFree(s.cast());
        Some(out)
    }
}

fn account_name(sid: *mut c_void) -> Option<String> {
    use windows_sys::Win32::Security::LookupAccountSidW;
    let mut name = [0u16; 256];
    let mut domain = [0u16; 256];
    let (mut n, mut d, mut use_) = (256u32, 256u32, 0);
    // SAFETY: buffers and their sizes are valid.
    let ok = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            name.as_mut_ptr(),
            &mut n,
            domain.as_mut_ptr(),
            &mut d,
            &mut use_,
        )
    };
    (ok != 0).then(|| {
        let domain = String::from_utf16_lossy(&domain[..d as usize]);
        let name = String::from_utf16_lossy(&name[..n as usize]);
        if domain.is_empty() {
            name
        } else {
            format!("{domain}\\{name}")
        }
    })
}

/// SID string and account name of a token's user.
pub fn token_user(token: HANDLE) -> Option<(String, String)> {
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_USER, TokenUser};
    let mut buf = vec![0u8; 256];
    let mut len = 0u32;
    // SAFETY: `buf` is large enough for TOKEN_USER plus its SID (checked by Win32).
    unsafe {
        if GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut len,
        ) == 0
        {
            return None;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let sid = sid_to_string(user.User.Sid)?;
        let name = account_name(user.User.Sid).unwrap_or_else(|| sid.clone());
        Some((sid, name))
    }
}

/// True when the token holds an enabled BUILTIN\Administrators group, i.e.
/// an elevated administrator (a UAC-filtered token does not count).
fn token_is_admin(token: HANDLE) -> bool {
    use windows_sys::Win32::Security::{
        CheckTokenMembership, CreateWellKnownSid, WinBuiltinAdministratorsSid,
    };
    let mut sid = [0u8; 68]; // SECURITY_MAX_SID_SIZE
    let mut size = sid.len() as u32;
    let mut member = 0;
    // SAFETY: valid buffers; `token` is an impersonation token.
    unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            std::ptr::null_mut(),
            sid.as_mut_ptr().cast(),
            &mut size,
        ) != 0
            && CheckTokenMembership(token, sid.as_mut_ptr().cast(), &mut member) != 0
            && member != 0
    }
}

/// Who is on the other end of a connected pipe.
#[derive(Debug, Clone)]
pub struct Caller {
    pub sid: String,
    pub name: String,
    pub is_admin: bool,
}

pub fn pipe_caller(pipe: HANDLE) -> Option<Caller> {
    use windows_sys::Win32::Security::{RevertToSelf, TOKEN_QUERY};
    use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
    // SAFETY: we impersonate only long enough to open the token, then revert.
    unsafe {
        if ImpersonateNamedPipeClient(pipe) == 0 {
            return None;
        }
        let mut token: HANDLE = std::ptr::null_mut();
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) != 0;
        if RevertToSelf() == 0 {
            // Never keep running as the client.
            std::process::abort();
        }
        if !opened {
            return None;
        }
        let token = Handle(token);
        let (sid, name) = token_user(token.0)?;
        let is_admin = sid == "S-1-5-18" || token_is_admin(token.0);
        Some(Caller {
            sid,
            name,
            is_admin,
        })
    }
}

/// User SID of the process on the other end of a pipe, readable before the
/// client has sent anything (impersonation is not). Only for counting
/// connections: process ids can be reused, so it never grants anything.
pub fn pipe_client_process_sid(pipe: HANDLE) -> Option<String> {
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let mut pid = 0u32;
    // SAFETY: valid pipe handle and out-pointers; handles owned by `Handle`.
    unsafe {
        if GetNamedPipeClientProcessId(pipe, &mut pid) == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let process = Handle(process);
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process.0, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let token = Handle(token);
        token_user(token.0).map(|(sid, _)| sid)
    }
}

/// True when this process runs as LocalSystem.
pub fn running_as_system() -> bool {
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: pseudo-handle of this process and a valid out-pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let token = Handle(token);
    token_user(token.0).is_some_and(|(sid, _)| sid == "S-1-5-18")
}

/// The user logged on in a session (needs LocalSystem).
pub fn session_user(session_id: u32) -> Option<(String, String)> {
    use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: out-pointer is valid; the token is closed by `Handle`.
    if unsafe { WTSQueryUserToken(session_id, &mut token) } == 0 {
        return None;
    }
    let token = Handle(token);
    token_user(token.0)
}

/// Milliseconds since Windows started.
pub fn uptime_ms() -> u64 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

#[cfg(test)]
pub(crate) fn dacl_sddl(path: &Path) -> String {
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    let w = wide(path.as_os_str());
    let mut sd: *mut c_void = std::ptr::null_mut();
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: valid out-pointers; both buffers are freed with LocalFree.
    unsafe {
        let rc = GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        assert_eq!(rc, 0);
        let ok = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            std::ptr::null_mut(),
        );
        assert_ne!(ok, 0);
        let s = from_wide_ptr(text);
        LocalFree(text.cast());
        LocalFree(sd);
        s
    }
}

/// Replaces the DACL of a file or folder with a protected one (no inheritance
/// from the parent), and its owner when `sddl` has one (`O:BA`): the owner of
/// an object may always change its DACL, so a folder a standard user created
/// before the install would otherwise stay theirs.
///
/// Only `path` itself changes. `SetNamedSecurityInfoW` would also rewrite the
/// inherited permissions of what a folder already holds, and through a hard
/// link planted there those of a file elsewhere.
pub fn set_protected_dacl(path: &Path, sddl: &str) -> std::io::Result<()> {
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSID, SetFileSecurityW,
    };
    let sd = SecurityDescriptor::from_sddl(sddl)?;
    let mut defaulted = 0;
    let mut owner: PSID = std::ptr::null_mut();
    let w = wide(path.as_os_str());
    // SAFETY: NUL-terminated path; `sd` outlives both calls.
    unsafe {
        if GetSecurityDescriptorOwner(sd.as_ptr(), &mut owner, &mut defaulted) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let owner_info = if owner.is_null() {
            0
        } else {
            OWNER_SECURITY_INFORMATION
        };
        if SetFileSecurityW(
            w.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION | owner_info,
            sd.as_ptr(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Fails unless `path` is a plain folder: not a junction, symlink or mount
/// point, which would send everything the service writes there elsewhere.
pub fn require_plain_dir(path: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !metadata.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a plain folder (a link?): refused",
            path.display()
        )));
    }
    Ok(())
}

/// True when `path` is a link (symlink, junction) or a file with more than
/// one name (hard link): writing to it, or changing its permissions, would
/// reach another file.
pub fn is_link(path: &Path) -> std::io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetFileInformationByHandle, OPEN_EXISTING,
    };
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(true);
    }
    if metadata.is_dir() {
        return Ok(false);
    }
    let w = wide(path.as_os_str());
    // SAFETY: NUL-terminated path; the handle is owned by `Handle`.
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let h = Handle(h);
    // SAFETY: valid handle and out-pointer.
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(h.0, &mut info) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(info.nNumberOfLinks > 1)
    }
}

/// Opens `path` for writing, creating it with the DACL of `sddl` when it does
/// not exist, so nobody can open a new file before its permissions are set.
/// An existing file keeps its own permissions (CreateFileW ignores the
/// descriptor then). `append` writes at the end, otherwise from the start.
pub fn open_with_sddl(path: &Path, sddl: &str, append: bool) -> std::io::Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, OPEN_ALWAYS,
        SYNCHRONIZE,
    };
    let sd = SecurityDescriptor::from_sddl(sddl)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ptr(),
        bInheritHandle: 0,
    };
    let access = if append {
        FILE_APPEND_DATA | SYNCHRONIZE
    } else {
        GENERIC_WRITE
    };
    let w = wide(path.as_os_str());
    // SAFETY: valid name and security attributes for the duration of the call.
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            access,
            FILE_SHARE_READ,
            &sa,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a valid handle we own from now on.
    let file = unsafe { std::fs::File::from_raw_handle(h) };
    if !append {
        file.set_len(0)?;
    }
    Ok(file)
}

/// SID of the owner of a file or folder.
pub fn owner_sid(path: &Path) -> std::io::Result<String> {
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::OWNER_SECURITY_INFORMATION;
    let w = wide(path.as_os_str());
    let mut owner: *mut c_void = std::ptr::null_mut();
    let mut sd: *mut c_void = std::ptr::null_mut();
    // SAFETY: out-pointers are valid; `sd` is freed with LocalFree and
    // `owner` points into it.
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
        let sid = sid_to_string(owner);
        LocalFree(sd);
        sid.ok_or_else(std::io::Error::last_os_error)
    }
}

/// Writes to the Windows Application event log under the OnlyClean source.
pub struct EventLog(HANDLE);

// SAFETY: event log handles may be used from any thread.
unsafe impl Send for EventLog {}
unsafe impl Sync for EventLog {}

#[derive(Clone, Copy)]
pub enum EventKind {
    Info,
    Warning,
    Error,
}

impl EventLog {
    pub fn open(source: &str) -> Option<EventLog> {
        use windows_sys::Win32::System::EventLog::RegisterEventSourceW;
        let w = wide(source);
        // SAFETY: valid string; null server means the local machine.
        let h = unsafe { RegisterEventSourceW(std::ptr::null(), w.as_ptr()) };
        (!h.is_null()).then_some(EventLog(h))
    }

    pub fn write(&self, kind: EventKind, message: &str) {
        use windows_sys::Win32::System::EventLog::{
            EVENTLOG_ERROR_TYPE, EVENTLOG_INFORMATION_TYPE, EVENTLOG_WARNING_TYPE, ReportEventW,
        };
        // Event ids of the message table embedded by build.rs: each is "%1".
        let (ty, id) = match kind {
            EventKind::Info => (EVENTLOG_INFORMATION_TYPE, 1),
            EventKind::Warning => (EVENTLOG_WARNING_TYPE, 2),
            EventKind::Error => (EVENTLOG_ERROR_TYPE, 3),
        };
        let w = wide(message);
        let strings = [w.as_ptr()];
        // SAFETY: one valid string for the message's single insert.
        unsafe {
            ReportEventW(
                self.0,
                ty,
                0,
                id,
                std::ptr::null_mut(),
                1,
                0,
                strings.as_ptr(),
                std::ptr::null(),
            );
        }
    }
}

impl Drop for EventLog {
    fn drop(&mut self) {
        // SAFETY: handle from RegisterEventSourceW.
        unsafe { windows_sys::Win32::System::EventLog::DeregisterEventSource(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_dacl_gives_users_read_only_access() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("onlyclean-config-acl-{unique}"));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "level = 'standard'\n").unwrap();

        set_protected_dacl(&file, crate::app::CONFIG_FILE_SDDL).unwrap();
        let dacl = dacl_sddl(&file);
        assert!(dacl.starts_with("D:P"), "{dacl}");
        assert!(dacl.contains("FR;;;BU)"), "{dacl}");
        assert!(
            !dacl.contains("FA;;;BU)") && !dacl.contains("FW;;;BU)"),
            "{dacl}"
        );

        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_folder_dacl_does_not_reach_the_files_inside() {
        let dir = std::env::temp_dir().join(format!("onlyclean-dacl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let target = dir.join("target.txt");
        std::fs::write(&target, b"x").unwrap();
        std::fs::hard_link(&target, data.join("link.txt")).unwrap();
        let before = dacl_sddl(&target);

        set_protected_dacl(&data, "D:PAI(A;OICI;FA;;;WD)").unwrap();
        let dacl = dacl_sddl(&data);
        assert!(
            dacl.starts_with("D:P") && dacl.ends_with("(A;OICI;FA;;;WD)"),
            "{dacl}"
        );
        assert_eq!(dacl_sddl(&target), before);
        // Files made later do inherit it.
        let new = data.join("new.txt");
        std::fs::write(&new, b"x").unwrap();
        assert!(dacl_sddl(&new).contains("FA;;;WD)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_file_gets_the_private_dacl_at_creation() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("onlyclean-sddl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("history.jsonl");
        let _ = std::fs::remove_file(&file);
        // The private DACL, plus the owner: tests run without elevation.
        let sddl = "D:PAI(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;OW)";
        open_with_sddl(&file, sddl, true)
            .unwrap()
            .write_all(b"a\n")
            .unwrap();
        open_with_sddl(&file, sddl, true)
            .unwrap()
            .write_all(b"b\n")
            .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "a\nb\n");
        let dacl = dacl_sddl(&file);
        assert!(dacl.starts_with("D:P"), "{dacl}");
        assert!(
            !dacl.contains(";BU)") && !dacl.contains(";AU)") && !dacl.contains(";WD)"),
            "{dacl}"
        );
        // Rewriting from the start truncates and keeps the DACL.
        open_with_sddl(&file, sddl, false)
            .unwrap()
            .write_all(b"c\n")
            .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "c\n");
        assert_eq!(dacl_sddl(&file), dacl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn links_in_the_data_folder_are_recognized() {
        let dir = std::env::temp_dir().join(format!("onlyclean-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let real = dir.join("real");
        std::fs::create_dir_all(&real).unwrap();
        require_plain_dir(&real).unwrap();

        let junction = dir.join("junction");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&real)
            .output()
            .is_ok_and(|o| o.status.success());
        if made {
            assert!(require_plain_dir(&junction).is_err());
            assert!(is_link(&junction).unwrap());
        }

        let file = real.join("history.jsonl");
        std::fs::write(&file, b"x").unwrap();
        assert!(!is_link(&file).unwrap());
        assert!(require_plain_dir(&file).is_err(), "a file is not a folder");
        let second = dir.join("second-name.jsonl");
        std::fs::hard_link(&file, &second).unwrap();
        assert!(is_link(&file).unwrap(), "two names: a hard link");
        assert!(is_link(&second).unwrap());
        assert!(!is_link(&real).unwrap());

        if made {
            std::fs::remove_dir(&junction).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
