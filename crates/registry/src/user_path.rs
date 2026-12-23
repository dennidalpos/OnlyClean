//! The user's PATH: folders listed there that are gone.
//!
//! Unlike the other categories, nothing is deleted: the `Path` value is
//! written again without the chosen entries, and all the others keep their
//! order and their exact text, `%VAR%` included. Only the user's own value:
//! the machine one is in `HKLM\SYSTEM`, which is never touched.

use crate::regfile::{Section, Value};
use crate::{eq, expand, local_path, missing_on_fixed_drive, root};
use onlyclean_core::{Hive, RegCategory, RegEntry};
use onlyclean_i18n::t;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, RegType};

pub const ENVIRONMENT: &str = "Environment";
const PATH: &str = "Path";
const SEMICOLON: u16 = b';' as u16;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// The key that holds the user's variables (the tests have their own).
pub fn is_environment(key: &str) -> bool {
    #[cfg(test)]
    if key.starts_with(crate::TEST_PREFIX) && key.ends_with(r"\Environment") {
        return true;
    }
    eq(key, ENVIRONMENT)
}

/// The value as stored: the text without its final NULs, which are kept
/// apart so that it can be written back identical.
#[derive(Debug, Clone, PartialEq)]
pub struct UserPath {
    text: Vec<u16>,
    nuls: usize,
    vtype: RegType,
}

impl UserPath {
    fn parse(bytes: &[u8], vtype: RegType) -> Option<UserPath> {
        if !matches!(vtype, RegType::REG_SZ | RegType::REG_EXPAND_SZ)
            || !bytes.len().is_multiple_of(2)
        {
            return None;
        }
        let mut text: Vec<u16> = bytes
            .as_chunks()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        let len = text.iter().rposition(|c| *c != 0).map_or(0, |i| i + 1);
        let nuls = text.len() - len;
        text.truncate(len);
        // A NUL inside, or quotes, which may hide a `;`: not for us.
        let plain = !text.contains(&0) && !text.contains(&u16::from(b'"'));
        plain.then_some(UserPath { text, nuls, vtype })
    }

    /// `None` when there is no value, or one we do not handle.
    pub fn read(key: &str) -> io::Result<Option<UserPath>> {
        let value = root(Hive::Hkcu)
            .open_subkey_with_flags(key, KEY_QUERY_VALUE)
            .and_then(|k| k.get_raw_value(PATH));
        match value {
            Ok(v) => Ok(UserPath::parse(&v.bytes, v.vtype)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn write(&self, key: &str) -> io::Result<()> {
        root(Hive::Hkcu)
            .open_subkey_with_flags(key, KEY_SET_VALUE)?
            .set_raw_value(
                PATH,
                &winreg::RegValue {
                    bytes: self.bytes().into(),
                    vtype: self.vtype.clone(),
                },
            )?;
        if eq(key, ENVIRONMENT) {
            announce();
        }
        Ok(())
    }

    fn bytes(&self) -> Vec<u8> {
        let nuls = std::iter::repeat_n(0u16, self.nuls);
        let units = self.text.iter().copied().chain(nuls);
        units.flat_map(u16::to_le_bytes).collect()
    }

    /// The entries, without those that are not valid text.
    fn segments(&self) -> impl Iterator<Item = String> {
        self.text
            .split(|c| *c == SEMICOLON)
            .filter_map(|s| String::from_utf16(s).ok())
    }

    fn without(&self, gone: &[&str]) -> UserPath {
        let gone: Vec<Vec<u16>> = gone.iter().map(|s| s.encode_utf16().collect()).collect();
        let kept: Vec<&[u16]> = self
            .text
            .split(|c| *c == SEMICOLON)
            .filter(|s| !gone.iter().any(|g| g == s))
            .collect();
        UserPath {
            text: kept.join(&SEMICOLON),
            ..self.clone()
        }
    }

    /// As it goes in a backup: the whole value.
    pub fn section(&self, key: &str) -> Section {
        Section {
            hive: Hive::Hkcu,
            path: key.to_string(),
            values: vec![Value {
                name: PATH.into(),
                vtype: self.vtype.clone() as u32,
                bytes: self.bytes(),
            }],
        }
    }
}

/// Tells the running programs, Explorer first, that the variables changed:
/// programs started from now on get the new PATH.
fn announce() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    let area: Vec<u16> = ENVIRONMENT.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated string that outlives the synchronous call.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            area.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            500,
            std::ptr::null_mut(),
        );
    }
}

/// The user changed a variable of `segment` after this process started, so
/// expanding it here could give a folder that PATH no longer means.
fn has_changed_variable(segment: &str, environment: &RegKey) -> bool {
    segment.split('%').skip(1).step_by(2).any(|name| {
        environment
            .get_value::<String, _>(name)
            .is_ok_and(|now| std::env::var(name).ok() != Some(expand(&now)))
    })
}

/// A folder on the way is a link: what it leads to may only be away.
fn behind_a_link(path: &Path) -> bool {
    path.ancestors().any(|p| {
        std::fs::symlink_metadata(p)
            .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    })
}

/// The folder of a PATH entry when it is certainly gone.
fn missing_folder(segment: &str, environment: &RegKey) -> Option<String> {
    if has_changed_variable(segment, environment) {
        return None;
    }
    let folder = expand(segment.trim());
    if folder.contains('%') {
        return None; // a variable nobody knows here
    }
    let path = local_path(&folder)?;
    // As something inside it: Windows' own folders count as such themselves.
    (missing_on_fixed_drive(&path)
        && missing_on_fixed_drive(&path.join("x"))
        && !behind_a_link(&path))
    .then_some(folder)
}

pub fn scan(key: &str, out: &mut Vec<RegEntry>) {
    let Ok(Some(path)) = UserPath::read(key) else {
        return;
    };
    let Ok(environment) = root(Hive::Hkcu).open_subkey_with_flags(key, KEY_QUERY_VALUE) else {
        return;
    };
    let mut seen = Vec::new();
    for segment in path.segments() {
        // Written twice, it goes twice: one line is enough.
        if seen.contains(&segment) {
            continue;
        }
        if let Some(folder) = missing_folder(&segment, &environment) {
            out.push(RegEntry {
                category: RegCategory::UserPath,
                hive: Hive::Hkcu,
                key: key.to_string(),
                value: Some(segment.clone()),
                name: segment.trim().to_string(),
                reason: t!(
                    "la cartella {folder} non esiste",
                    "the folder {folder} does not exist"
                ),
            });
        }
        seen.push(segment);
    }
}

/// Writes PATH without `gone`, only if it still is as it was when the backup
/// was made.
pub fn remove(key: &str, backed_up: &UserPath, gone: &[&str]) -> io::Result<()> {
    if UserPath::read(key)?.as_ref() != Some(backed_up) {
        return Err(io::Error::other(t!(
            "il PATH è cambiato nel frattempo, non toccato",
            "PATH changed meanwhile, left alone"
        )));
    }
    backed_up.without(gone).write(key)
}

/// Puts a PATH from a backup back, whole. Entries added after that backup
/// stay, at the end: they are returned, so that the user is told.
pub fn restore(key: &str, value: &Value) -> io::Result<Vec<String>> {
    let vtype = crate::reg_type(value.vtype);
    let mut path = UserPath::parse(&value.bytes, vtype)
        .filter(|_| eq(&value.name, PATH))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                t!(
                    "il backup contiene un valore non ripristinabile: {}",
                    "the backup holds a value that cannot be restored: {}",
                    value.name
                ),
            )
        })?;
    // The value may be missing, but one we cannot read must not be replaced.
    let present = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(key, KEY_QUERY_VALUE)
        .and_then(|k| k.get_raw_value(PATH))
        .is_ok();
    let current = UserPath::read(key)?;
    if present && current.is_none() {
        return Err(io::Error::other(t!(
            "il PATH attuale contiene virgolette o dati non previsti, non toccato",
            "the current PATH holds quotes or unexpected data, left alone"
        )));
    }
    let same = |s: &str| s.trim().trim_end_matches('\\').to_lowercase();
    let known: Vec<String> = path.segments().map(|s| same(&s)).collect();
    let added: Vec<String> = current
        .iter()
        .flat_map(UserPath::segments)
        .filter(|s| !same(s).is_empty() && !known.contains(&same(s)))
        .collect();
    for segment in &added {
        if path.text.last().is_some_and(|c| *c != SEMICOLON) {
            path.text.push(SEMICOLON);
        }
        path.text.extend(segment.encode_utf16());
        if segment.contains('%') {
            path.vtype = RegType::REG_EXPAND_SZ;
        }
    }
    path.write(key)?;
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TestKey;
    use crate::{allowed, clean_entries, list_backups};

    fn set(t: &TestKey, text: &str, vtype: RegType) -> String {
        let bytes: Vec<u8> = text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        t.key(ENVIRONMENT)
            .set_raw_value(
                PATH,
                &winreg::RegValue {
                    bytes: bytes.into(),
                    vtype,
                },
            )
            .unwrap();
        format!(r"{}\{ENVIRONMENT}", t.0)
    }

    fn get(key: &str) -> (String, RegType) {
        let path = UserPath::read(key).unwrap().unwrap();
        assert_eq!(path.nuls, 1);
        (String::from_utf16(&path.text).unwrap(), path.vtype)
    }

    fn proposed(key: &str) -> Vec<RegEntry> {
        let mut out = Vec::new();
        scan(key, &mut out);
        out
    }

    #[test]
    fn only_folders_certainly_gone_are_proposed() {
        let t = TestKey::new("path-scan");
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().display().to_string();
        std::fs::create_dir(tmp.path().join("real")).unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(tmp.path().join("link"))
            .arg(tmp.path().join("real"))
            .output()
            .unwrap();
        assert!(ok.status.success());
        let windir = std::env::var("windir").unwrap();
        let spared = [
            format!(r"{dir}\real"),
            format!(r"{dir}\link\gone"),
            r"\\server\share\bin".to_string(),
            "relative".into(),
            r"%ONLYCLEAN_NOBODY%\bin".into(),
            format!(r"{windir}\gone-onlyclean"),
            r"C:\Program Files\WindowsApps".into(),
            String::new(),
        ];
        let text = format!(r"{};{dir}\gone;{dir}\gone;", spared.join(";"));
        let key = set(&t, &text, RegType::REG_EXPAND_SZ);
        let found = proposed(&key);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].value, Some(format!(r"{dir}\gone")));

        // Quotes may hide a `;`; another type is not a PATH.
        let key = set(&t, &format!("\"{dir}\\a;b\";{dir}\\gone"), RegType::REG_SZ);
        assert!(proposed(&key).is_empty());
        let key = set(&t, &format!(r"{dir}\gone"), RegType::REG_BINARY);
        assert!(proposed(&key).is_empty());
    }

    /// A variable the user changed after this process started.
    #[test]
    fn a_changed_variable_is_not_trusted() {
        let t = TestKey::new("path-var");
        let key = set(&t, r"%TEMP%\gone-onlyclean", RegType::REG_EXPAND_SZ);
        assert_eq!(proposed(&key).len(), 1);
        t.key(ENVIRONMENT)
            .set_value("TEMP", &r"C:\elsewhere")
            .unwrap();
        assert!(proposed(&key).is_empty());
    }

    #[test]
    fn the_rest_of_the_value_stays_identical() {
        for vtype in [RegType::REG_EXPAND_SZ, RegType::REG_SZ] {
            let t = TestKey::new("path-clean");
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path().display().to_string();
            let before =
                format!(r" C:\Windows ;{base}\a;%SystemRoot%\x;;{base}\b;C:\Città;{base}\a;");
            let key = set(&t, &before, vtype.clone());
            let entries = proposed(&key);
            let entries: Vec<RegEntry> = entries
                .into_iter()
                .filter(|e| e.name.starts_with(&base))
                .collect();
            assert_eq!(entries.len(), 2);
            let result = clean_entries(Hive::Hkcu, &entries, dir.path()).unwrap();
            assert_eq!(result.removed.len(), 2, "{result:?}");
            let after = r" C:\Windows ;%SystemRoot%\x;;C:\Città;";
            assert_eq!(get(&key), (after.to_string(), vtype.clone()));

            // Two entries, one value in the backup.
            let backup = &list_backups(dir.path())[0];
            assert_eq!(backup.entries, 2);
            let file = dir.path().join(&backup.name);
            let restored = crate::restore(&file, Hive::Hkcu).unwrap();
            assert_eq!(restored.values, 1);
            assert!(restored.notes.is_empty());
            assert_eq!(get(&key), (before, vtype));
        }
    }

    #[test]
    fn a_restore_keeps_what_was_added_since() {
        let t = TestKey::new("path-restore");
        let dir = tempfile::tempdir().unwrap();
        let gone = format!(r"{}\gone", dir.path().display());
        let key = set(&t, &format!(r"{gone};C:\Windows"), RegType::REG_SZ);
        let result = clean_entries(Hive::Hkcu, &proposed(&key), dir.path()).unwrap();
        set(&t, r"C:\Windows\;D:\New;%SystemRoot%\y", RegType::REG_SZ);
        let file = dir.path().join(result.backup.unwrap());
        let restored = crate::restore(&file, Hive::Hkcu).unwrap();
        assert_eq!(restored.notes.len(), 1);
        assert!(
            restored.notes[0].contains(r"D:\New"),
            "{:?}",
            restored.notes
        );
        let expected = format!(r"{gone};C:\Windows;D:\New;%SystemRoot%\y");
        assert_eq!(get(&key), (expected, RegType::REG_EXPAND_SZ));
    }

    #[test]
    fn a_path_changed_after_the_backup_is_left_alone() {
        let t = TestKey::new("path-race");
        let key = set(&t, r"C:\a;C:\b", RegType::REG_SZ);
        let old = UserPath::read(&key).unwrap().unwrap();
        set(&t, r"C:\a;C:\b;C:\new", RegType::REG_SZ);
        assert!(remove(&key, &old, &[r"C:\a"]).is_err());
        assert_eq!(get(&key).0, r"C:\a;C:\b;C:\new");
    }

    #[test]
    fn only_the_users_path_is_allowed() {
        let entry = |hive, key: &str, value: Option<&str>| RegEntry {
            category: RegCategory::UserPath,
            hive,
            key: key.into(),
            value: value.map(Into::into),
            name: String::new(),
            reason: String::new(),
        };
        assert!(allowed(&entry(Hive::Hkcu, "Environment", Some(r"C:\a"))));
        assert!(!allowed(&entry(Hive::Hkcu, "Environment", None)));
        assert!(!allowed(&entry(Hive::Hkcu, "Environment", Some(" "))));
        assert!(!allowed(&entry(Hive::Hkcu, r"Environment\x", Some("a"))));
        assert!(!allowed(&entry(
            Hive::Hklm,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            Some(r"C:\a")
        )));
        // A backup may only bring back Path itself, as text.
        let value = |name: &str, vtype: u32| Value {
            name: name.into(),
            vtype,
            bytes: vec![b'a', 0, 0, 0],
        };
        assert!(restore("Environment", &value("ComSpec", 1)).is_err());
        assert!(restore("Environment", &value("Path", 3)).is_err());
    }
}
