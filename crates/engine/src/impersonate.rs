//! Cleaning a user's own folders with that user's rights.
//!
//! A second line of defence for the service (LocalSystem): while it cleans
//! the per-user categories of someone who is logged on, the thread wears that
//! user's token, so even a link the handle checks missed could only lead
//! where the user could delete anyway. Users who are not logged on have no
//! token to borrow; their folders are cleaned with the handle checks alone.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, RevertToSelf, SecurityImpersonation, TOKEN_IMPERSONATE,
    TOKEN_QUERY, TOKEN_USER, TokenImpersonation, TokenUser,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_SESSION_INFOW, WTSEnumerateSessionsW, WTSFreeMemory, WTSQueryUserToken,
};
use windows_sys::Win32::System::Threading::SetThreadToken;

struct Token(HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: a token handle we own, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// While alive, the current thread acts as a user. Dropping it reverts.
pub struct AsUser(());

impl Drop for AsUser {
    fn drop(&mut self) {
        // SAFETY: no arguments.
        if unsafe { RevertToSelf() } == 0 {
            // Never keep running as someone else.
            std::process::abort();
        }
    }
}

/// SID of the account running this process.
pub fn process_user_sid() -> Option<String> {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle needs no closing; the token is owned by `Token`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = Token(token);
    token_sid(token.0)
}

fn token_sid(token: HANDLE) -> Option<String> {
    let mut buf = vec![0u64; 64]; // 512 bytes, aligned for TOKEN_USER
    let mut len = 0u32;
    // SAFETY: `buf` is writable for the byte length passed; the SID string
    // is freed with LocalFree after copying it.
    unsafe {
        if GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut len,
        ) == 0
        {
            return None;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
            return None;
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Some(sid)
    }
}

/// The token of a logged-on session of the user with this SID.
fn session_token(sid: &str) -> Option<Token> {
    let mut sessions: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: the session list is freed with WTSFreeMemory; tokens are owned
    // by `Token`. WTSQueryUserToken only works as LocalSystem.
    unsafe {
        if WTSEnumerateSessionsW(std::ptr::null_mut(), 0, 1, &mut sessions, &mut count) == 0 {
            return None;
        }
        let list = std::slice::from_raw_parts(sessions, count as usize);
        let mut found = None;
        for s in list {
            let mut raw: HANDLE = std::ptr::null_mut();
            if WTSQueryUserToken(s.SessionId, &mut raw) == 0 {
                continue;
            }
            let token = Token(raw);
            if token_sid(token.0).as_deref() == Some(sid) {
                found = Some(token);
                break;
            }
        }
        WTSFreeMemory(sessions.cast());
        found
    }
}

/// Makes the current thread act as the logged-on user `sid`; `None` when
/// that user has no session or we are not LocalSystem.
pub fn as_user(sid: &str) -> Option<AsUser> {
    let primary = session_token(sid)?;
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: valid token; the duplicate is owned by `Token`.
    unsafe {
        if DuplicateTokenEx(
            primary.0,
            TOKEN_IMPERSONATE | TOKEN_QUERY,
            std::ptr::null(),
            SecurityImpersonation,
            TokenImpersonation,
            &mut raw,
        ) == 0
        {
            return None;
        }
        let impersonation = Token(raw);
        if SetThreadToken(std::ptr::null(), impersonation.0) == 0 {
            return None;
        }
    }
    Some(AsUser(()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn needs_local_system() {
        // A normal test process cannot query session tokens.
        assert!(super::as_user("S-1-5-21-0-0-0-1000").is_none());
    }
}
