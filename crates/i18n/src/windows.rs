//! Windows side: display language, per-user override in the registry.

use crate::{Lang, Pref, REG_KEY, REG_VALUE, env_override, resolve, set_current};
use windows_sys::Win32::Globalization::{
    GetSystemDefaultUILanguage, GetUserDefaultUILanguage, GetUserPreferredUILanguages,
    MUI_LANGUAGE_NAME,
};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_USERS, KEY_SET_VALUE};

/// The display language of the current user: the first of the preferred UI
/// languages, or the default UI language.
pub fn windows_lang() -> Lang {
    preferred_ui_languages()
        .first()
        .map(|tag| Lang::from_tag(tag))
        // SAFETY: no arguments, no preconditions.
        .unwrap_or_else(|| Lang::from_langid(unsafe { GetUserDefaultUILanguage() }))
}

/// The system UI language (the language of the Windows installation), for
/// text written by the service: Event Log aside, reports and messages.
pub fn system_lang() -> Lang {
    // SAFETY: no arguments, no preconditions.
    Lang::from_langid(unsafe { GetSystemDefaultUILanguage() })
}

fn preferred_ui_languages() -> Vec<String> {
    let mut count = 0u32;
    let mut len = 0u32;
    // SAFETY: a null buffer asks for the needed length in `len`.
    let ok = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if ok == 0 || len == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` holds `len` UTF-16 units, as the first call asked.
    let ok = unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buf.as_mut_ptr(), &mut len)
    };
    if ok == 0 {
        return Vec::new();
    }
    multi_sz(&buf[..(len as usize).min(buf.len())])
}

/// Splits a double-NUL-terminated UTF-16 list.
fn multi_sz(buf: &[u16]) -> Vec<String> {
    buf.split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// The override stored under `root` (HKCU, or `HKU\<SID>` for another user).
/// A missing or unknown value is [`Pref::Auto`].
pub fn read_pref(root: &RegKey) -> Pref {
    root.open_subkey(REG_KEY)
        .and_then(|k| k.get_value::<String, _>(REG_VALUE))
        .map(|v| Pref::parse(&v))
        .unwrap_or_default()
}

/// The override of the current user.
pub fn user_pref() -> Pref {
    read_pref(&RegKey::predef(HKEY_CURRENT_USER))
}

/// Saves the override of the current user; [`Pref::Auto`] removes the value.
pub fn set_user_pref(pref: Pref) -> std::io::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match pref {
        Pref::Auto => match hkcu.open_subkey_with_flags(REG_KEY, KEY_SET_VALUE) {
            Ok(key) => match key.delete_value(REG_VALUE) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        },
        _ => {
            let (key, _) = hkcu.create_subkey(REG_KEY)?;
            key.set_value(REG_VALUE, &pref.as_str())
        }
    }
}

/// Language of another user, from their loaded hive (`HKU\<SID>`): the
/// override, then their preferred UI languages, then the system language.
/// Used by the service for the toasts it shows in that user's session.
pub fn hive_lang(user_root: &RegKey) -> Lang {
    if let Some(lang) = env_override().and_then(|v| Pref::parse(&v).lang()) {
        return lang;
    }
    if let Some(lang) = read_pref(user_root).lang() {
        return lang;
    }
    let desktop = user_root.open_subkey(r"Control Panel\Desktop");
    let preferred = desktop
        .as_ref()
        .ok()
        .and_then(|d| {
            d.get_value::<Vec<String>, _>("PreferredUILanguages")
                .ok()
                .or_else(|| {
                    d.open_subkey("MuiCached")
                        .and_then(|m| m.get_value::<Vec<String>, _>("MachinePreferredUILanguages"))
                        .ok()
                })
        })
        .and_then(|v| v.into_iter().find(|s| !s.is_empty()));
    preferred.map_or_else(system_lang, |tag| Lang::from_tag(&tag))
}

/// Language of the user with this SID, from their hive under HKEY_USERS
/// when it is loaded (they are signed in), else the system language.
pub fn sid_lang(sid: &str) -> Lang {
    match RegKey::predef(HKEY_USERS).open_subkey(sid) {
        Ok(root) => hive_lang(&root),
        Err(_) => env_override()
            .and_then(|v| Pref::parse(&v).lang())
            .unwrap_or_else(system_lang),
    }
}

/// The language of the current user (environment, override, Windows), also
/// made current for this process. For the tray and the CLI.
pub fn init_user() -> Lang {
    let lang = resolve(env_override().as_deref(), user_pref(), windows_lang());
    set_current(lang);
    lang
}

/// The system language (or [`ENV_VAR`]), also made current for this
/// process. For the service, which runs as SYSTEM.
pub fn init_system() -> Lang {
    let lang = resolve(env_override().as_deref(), Pref::Auto, system_lang());
    set_current(lang);
    lang
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_multi_sz() {
        let buf: Vec<u16> = "it-IT\0en-US\0\0".encode_utf16().collect();
        assert_eq!(multi_sz(&buf), ["it-IT", "en-US"]);
        assert!(multi_sz(&[0, 0]).is_empty());
    }

    #[test]
    fn windows_answers() {
        // Whatever the machine, these return a language without failing.
        let _ = windows_lang();
        let _ = system_lang();
        let _ = user_pref();
    }
}
