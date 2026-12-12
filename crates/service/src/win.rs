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

/// Replaces the folder's DACL with a protected one (no inheritance from the
/// parent) and propagates it to existing children.
pub fn set_protected_dacl(path: &Path, sddl: &str) -> std::io::Result<()> {
    use windows_sys::Win32::Security::Authorization::{SE_FILE_OBJECT, SetNamedSecurityInfoW};
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl,
        PROTECTED_DACL_SECURITY_INFORMATION,
    };
    let sd = SecurityDescriptor::from_sddl(sddl)?;
    let (mut present, mut defaulted) = (0, 0);
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let w = wide(path.as_os_str());
    // SAFETY: `sd` stays alive while `dacl`, which points into it, is used.
    unsafe {
        if GetSecurityDescriptorDacl(sd.as_ptr(), &mut present, &mut dacl, &mut defaulted) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let rc = SetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        );
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
    }
    Ok(())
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
