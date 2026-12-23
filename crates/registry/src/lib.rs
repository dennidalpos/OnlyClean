//! Conservative registry cleaning, only on request (phase 5).
//!
//! The scan proposes leftovers in a few well-known places; nothing is
//! removed without a selection, a `.reg` backup first, and a new scan that
//! still proposes the same entry. Only keys on a fixed allow list are ever
//! touched: never `HKLM\SYSTEM`, services, drivers or COM registrations.
//!
//! HKCU is changed by the user's own process; HKLM only by an administrator,
//! through the service.

pub mod regfile;
mod user_path;

use onlyclean_core::{Hive, RegBackup, RegCategory, RegCleanResult, RegEntry};
use onlyclean_i18n::{plural, t};
use regfile::{Section, Value};
use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use user_path::{ENVIRONMENT, UserPath};
use winreg::RegKey;
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, RegType,
};

const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL_WOW: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
const APP_PATHS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths";
const SHARED_DLLS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs";
const SHARED_DLLS_WOW: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\SharedDLLs";
const CLASSES: &str = r"Software\Classes";
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";

/// Explorer lists of recent items: (path under [`EXPLORER`], Italian and
/// English label).
const MRU_LISTS: &[(&str, &str, &str)] = &[
    (
        "RunMRU",
        "Comandi di Esegui (Win+R)",
        "Run commands (Win+R)",
    ),
    (
        "TypedPaths",
        "Percorsi digitati in Esplora file",
        "Paths typed in File Explorer",
    ),
    ("RecentDocs", "Documenti recenti", "Recent documents"),
    (
        r"ComDlg32\OpenSavePidlMRU",
        "Finestre Apri/Salva: file",
        "Open/Save dialogs: files",
    ),
    (
        r"ComDlg32\LastVisitedPidlMRU",
        "Finestre Apri/Salva: cartelle",
        "Open/Save dialogs: folders",
    ),
];

/// Subkeys of `Software\Classes` that are COM or system plumbing, never
/// file types: left alone even when their commands look broken.
const CLASSES_SKIP: &[&str] = &[
    "CLSID",
    "Interface",
    "TypeLib",
    "AppID",
    "WOW6432Node",
    "Local Settings",
    "Applications",
    "SystemFileAssociations",
    "*",
    "Directory",
    "Drive",
    "Folder",
    "AllFilesystemObjects",
];

fn root(hive: Hive) -> RegKey {
    RegKey::predef(match hive {
        Hive::Hklm => HKEY_LOCAL_MACHINE,
        Hive::Hkcu => HKEY_CURRENT_USER,
    })
}

fn eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// `path` is `parent\<one component>`, case-insensitive.
fn child_of(path: &str, parent: &str) -> bool {
    below(path, parent).is_some_and(|name| !name.is_empty() && !name.contains('\\'))
}

/// What follows `parent\` in `path`, case-insensitive. A key name may hold any
/// character, so the cut must not fall inside one.
fn below<'a>(path: &'a str, parent: &str) -> Option<&'a str> {
    let head = path.get(..parent.len())?;
    let tail = path[parent.len()..].strip_prefix('\\')?;
    eq(head, parent).then_some(tail)
}

/// Prefix used by the tests for their own keys under HKCU.
#[cfg(test)]
const TEST_PREFIX: &str = r"Software\OnlyClean-test-";

/// The allow list: the only keys, values and PATH entries a clean may remove.
pub fn allowed(e: &RegEntry) -> bool {
    #[cfg(test)]
    if e.hive == Hive::Hkcu && e.key.starts_with(TEST_PREFIX) {
        return true;
    }
    let key = e.key.as_str();
    if key.split('\\').any(str::is_empty) {
        return false;
    }
    match (e.category, e.hive, &e.value) {
        (RegCategory::Uninstall, Hive::Hklm, None) => {
            child_of(key, UNINSTALL) || child_of(key, UNINSTALL_WOW)
        }
        (RegCategory::Uninstall, Hive::Hkcu, None) => child_of(key, UNINSTALL),
        (RegCategory::AppPaths, Hive::Hklm, None) => child_of(key, APP_PATHS),
        (RegCategory::SharedDlls, Hive::Hklm, Some(_)) => {
            eq(key, SHARED_DLLS) || eq(key, SHARED_DLLS_WOW)
        }
        (RegCategory::FileAssoc, Hive::Hkcu, None) => {
            // Software\Classes\<type>\shell\<verb>
            let parts: Vec<&str> = key.split('\\').collect();
            parts.len() == 5
                && eq(parts[0], "Software")
                && eq(parts[1], "Classes")
                && !CLASSES_SKIP.iter().any(|s| eq(s, parts[2]))
                && eq(parts[3], "shell")
        }
        (RegCategory::Mru, Hive::Hkcu, None) => MRU_LISTS
            .iter()
            .any(|(p, _, _)| eq(key, &format!(r"{EXPLORER}\{p}"))),
        (RegCategory::UserPath, Hive::Hkcu, Some(segment)) => {
            eq(key, ENVIRONMENT) && !segment.trim().is_empty() && !segment.contains(';')
        }
        _ => false,
    }
}

/// A restore may only write under the places a clean can remove from.
fn restorable(hive: Hive, path: &str) -> bool {
    #[cfg(test)]
    if hive == Hive::Hkcu && path.starts_with(TEST_PREFIX) {
        return true;
    }
    let under = |base: &str| eq(path, base) || below(path, base).is_some();
    match hive {
        Hive::Hklm => [
            UNINSTALL,
            UNINSTALL_WOW,
            APP_PATHS,
            SHARED_DLLS,
            SHARED_DLLS_WOW,
        ]
        .iter()
        .any(|b| under(b)),
        Hive::Hkcu => {
            under(UNINSTALL)
                || eq(path, ENVIRONMENT)
                || under(CLASSES)
                    && !CLASSES_SKIP
                        .iter()
                        .any(|s| under(&format!(r"{CLASSES}\{s}")))
                || MRU_LISTS
                    .iter()
                    .any(|(p, _, _)| under(&format!(r"{EXPLORER}\{p}")))
        }
    }
}

// ------------------------------------------------------------------ paths

/// `%VAR%` expanded from the environment; unknown variables stay as they are.
fn expand(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) if !name.is_empty() => out.push_str(&v),
                    _ => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Extensions of a program: where one of them ends, its path may end.
const PROGRAM_EXTENSIONS: [&str; 4] = [".exe", ".com", ".bat", ".cmd"];

/// `path` when it is absolute and local (`X:\...`).
fn local_path(path: &str) -> Option<PathBuf> {
    let path = path.trim().trim_end_matches(',');
    let b = path.as_bytes();
    (b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\')
        .then(|| PathBuf::from(path))
}

/// Every path an unquoted command may run, shortest first: Windows tries
/// each part that ends at a space. The flag marks those that end with a
/// program's extension.
fn unquoted_paths(command: &str) -> Vec<(&str, bool)> {
    // ASCII lower case keeps the byte positions.
    let lower = command.to_ascii_lowercase();
    let mut ends: Vec<usize> = command.match_indices(' ').map(|(i, _)| i).collect();
    ends.push(command.len());
    for ext in PROGRAM_EXTENSIONS {
        ends.extend(
            lower
                .match_indices(ext)
                .map(|(i, _)| i + ext.len())
                // Not in the middle of a name, as in `a.common\b.exe`.
                .filter(|end| {
                    !lower[*end..].starts_with(|c: char| c.is_alphanumeric() || c == '.')
                }),
        );
    }
    ends.sort_unstable();
    ends.dedup();
    ends.into_iter()
        .map(|end| {
            let program = PROGRAM_EXTENSIONS
                .iter()
                .any(|ext| lower[..end].ends_with(ext));
            (&command[..end], program)
        })
        .collect()
}

/// The program of a command line: `"C:\a b\x.exe" /S` or
/// `C:\a b\x.exe /S`. Only absolute local paths (`X:\...`) count. Without
/// quotes the path ends at the first extension of a program; with none there
/// is no telling where it ends, so the answer is `None`.
fn command_exe(command: &str) -> Option<PathBuf> {
    let command = expand(command.trim());
    match command.strip_prefix('"') {
        Some(rest) => local_path(rest.split('"').next()?),
        None => unquoted_paths(&command)
            .into_iter()
            .find(|(_, program)| *program)
            .and_then(|(path, _)| local_path(path)),
    }
}

/// The program of `command` when it is certainly gone: nothing that the
/// command could run exists. When in doubt, `None`.
fn missing_program(command: &str) -> Option<PathBuf> {
    let exe = command_exe(command)?;
    if !missing_on_fixed_drive(&exe) {
        return None;
    }
    // Windows adds .exe to a name without it.
    let with_exe = |path: &Path| {
        let mut name = path.as_os_str().to_owned();
        name.push(".exe");
        PathBuf::from(name)
    };
    let expanded = expand(command.trim());
    let mut candidates = vec![exe.clone()];
    if !expanded.starts_with('"') {
        candidates.extend(
            unquoted_paths(&expanded)
                .into_iter()
                .filter_map(|(path, _)| local_path(path)),
        );
    }
    let gone = candidates
        .iter()
        .all(|path| !may_be_file(path) && !may_be_file(&with_exe(path)));
    gone.then_some(exe)
}

/// Whether a file is there, or Windows does not let us tell. A folder is not
/// a program: `C:\a b` does not make `C:\a b c.exe` exist.
fn may_be_file(path: &Path) -> bool {
    const ERROR_INVALID_NAME: i32 = 123;
    match std::fs::symlink_metadata(path) {
        Ok(meta) => !meta.is_dir(),
        Err(e) => {
            !matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) && e.raw_os_error() != Some(ERROR_INVALID_NAME)
        }
    }
}

/// Paths owned by Windows itself: what points there is left alone, even
/// when the file looks missing (servicing, virtualized or protected folders).
fn windows_owned(path: &Path) -> bool {
    let p = path.to_string_lossy().to_ascii_lowercase();
    let windir = std::env::var("windir")
        .or_else(|_| std::env::var("SystemRoot"))
        .unwrap_or_else(|_| r"C:\Windows".into())
        .to_ascii_lowercase();
    p == windir
        || p.starts_with(&format!("{windir}\\"))
        || p.contains(r"\windowsapps\")
        || p.contains(r"\systemapps\")
}

/// True only for a path on a fixed local drive that certainly does not
/// exist (NotFound, not access denied), outside Windows' own folders. A
/// file on a removable, network or missing drive is never called missing.
fn missing_on_fixed_drive(path: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    const DRIVE_FIXED: u32 = 3;
    if windows_owned(path) {
        return false;
    }
    let s = path.to_string_lossy();
    let Some(drive) = s.get(..3) else {
        return false;
    };
    let wide: Vec<u16> = drive.encode_utf16().chain(Some(0)).collect();
    // SAFETY: NUL-terminated string valid for the call.
    let fixed = unsafe { GetDriveTypeW(wide.as_ptr()) } == DRIVE_FIXED;
    fixed
        && matches!(
            std::fs::symlink_metadata(path),
            Err(e) if e.kind() == io::ErrorKind::NotFound
        )
}

// ------------------------------------------------------------------ scans

fn string_value(key: &RegKey, name: &str) -> Option<String> {
    key.get_value::<String, _>(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn dword(key: &RegKey, name: &str) -> Option<u32> {
    key.get_value::<u32, _>(name).ok()
}

/// Uninstall entries whose uninstaller is gone: never Windows Installer
/// packages, hidden system components or updates of another product.
fn scan_uninstall(hive: Hive, base: &str, out: &mut Vec<RegEntry>) {
    let Ok(parent) = root(hive).open_subkey_with_flags(base, KEY_READ) else {
        return;
    };
    for name in parent.enum_keys().flatten() {
        let Ok(k) = parent.open_subkey_with_flags(&name, KEY_READ) else {
            continue;
        };
        if dword(&k, "WindowsInstaller") == Some(1)
            || dword(&k, "SystemComponent") == Some(1)
            || string_value(&k, "ParentKeyName").is_some()
        {
            continue;
        }
        let Some(exe) = string_value(&k, "UninstallString").and_then(|c| missing_program(&c))
        else {
            continue;
        };
        if let Some(dir) = string_value(&k, "InstallLocation")
            && Path::new(&expand(&dir)).exists()
        {
            continue;
        }
        out.push(RegEntry {
            category: RegCategory::Uninstall,
            hive,
            key: format!(r"{base}\{name}"),
            value: None,
            name: string_value(&k, "DisplayName").unwrap_or(name),
            reason: t!(
                "il programma di disinstallazione {} non esiste",
                "the uninstaller {} does not exist",
                exe.display()
            ),
        });
    }
}

/// App Paths whose executable is gone.
fn scan_app_paths(base: &str, out: &mut Vec<RegEntry>) {
    let Ok(parent) = root(Hive::Hklm).open_subkey_with_flags(base, KEY_READ) else {
        return;
    };
    for name in parent.enum_keys().flatten() {
        let Ok(k) = parent.open_subkey_with_flags(&name, KEY_READ) else {
            continue;
        };
        let Some(exe) = string_value(&k, "").and_then(|c| missing_program(&c)) else {
            continue;
        };
        out.push(RegEntry {
            category: RegCategory::AppPaths,
            hive: Hive::Hklm,
            key: format!(r"{base}\{name}"),
            value: None,
            name,
            reason: t!("{} non esiste", "{} does not exist", exe.display()),
        });
    }
}

/// SharedDLLs counters of files that are gone, one entry per value.
fn scan_shared_dlls(base: &str, out: &mut Vec<RegEntry>) {
    let Ok(k) = root(Hive::Hklm).open_subkey_with_flags(base, KEY_READ) else {
        return;
    };
    for (name, _) in k.enum_values().flatten() {
        let path = PathBuf::from(expand(&name));
        if command_exe(&format!("\"{name}\"")).is_some() && missing_on_fixed_drive(&path) {
            out.push(RegEntry {
                category: RegCategory::SharedDlls,
                hive: Hive::Hklm,
                key: base.to_string(),
                value: Some(name.clone()),
                name: path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| name.clone()),
                reason: t!("{} non esiste", "{} does not exist", path.display()),
            });
        }
    }
}

/// `<type>\shell\<verb>` of the user's file types whose command runs a
/// missing program. Verbs handled by COM (`DelegateExecute`) are skipped.
fn scan_file_assoc(base: &str, out: &mut Vec<RegEntry>) {
    let Ok(classes) = root(Hive::Hkcu).open_subkey_with_flags(base, KEY_READ) else {
        return;
    };
    for class in classes.enum_keys().flatten() {
        if CLASSES_SKIP.iter().any(|s| eq(s, &class)) {
            continue;
        }
        let Ok(shell) = classes.open_subkey_with_flags(format!(r"{class}\shell"), KEY_READ) else {
            continue;
        };
        for verb in shell.enum_keys().flatten() {
            let Ok(command) = shell.open_subkey_with_flags(format!(r"{verb}\command"), KEY_READ)
            else {
                continue;
            };
            if string_value(&command, "DelegateExecute").is_some() {
                continue;
            }
            let Some(exe) = string_value(&command, "").and_then(|c| missing_program(&c)) else {
                continue;
            };
            out.push(RegEntry {
                category: RegCategory::FileAssoc,
                hive: Hive::Hkcu,
                key: format!(r"{base}\{class}\shell\{verb}"),
                value: None,
                name: format!("{class} ({verb})"),
                reason: t!("{} non esiste", "{} does not exist", exe.display()),
            });
        }
    }
}

/// Explorer's recent lists that hold something.
fn scan_mru(base: &str, out: &mut Vec<RegEntry>) {
    for (path, label_it, label_en) in MRU_LISTS {
        let key = format!(r"{base}\{path}");
        let Ok(k) = root(Hive::Hkcu).open_subkey_with_flags(&key, KEY_READ) else {
            continue;
        };
        let Ok(info) = k.query_info() else { continue };
        let items = info.values as usize + info.sub_keys as usize;
        if items > 0 {
            let noun = plural(items, "entry", "entries");
            let voci = plural(items, "voce", "voci");
            out.push(RegEntry {
                category: RegCategory::Mru,
                hive: Hive::Hkcu,
                key,
                value: None,
                name: onlyclean_i18n::pick(label_it, label_en).to_string(),
                reason: t!("{items} {voci}", "{items} {noun}"),
            });
        }
    }
}

/// Everything the scan proposes in one hive.
pub fn scan(hive: Hive) -> Vec<RegEntry> {
    let mut out = Vec::new();
    match hive {
        Hive::Hklm => {
            scan_uninstall(Hive::Hklm, UNINSTALL, &mut out);
            scan_uninstall(Hive::Hklm, UNINSTALL_WOW, &mut out);
            scan_app_paths(APP_PATHS, &mut out);
            scan_shared_dlls(SHARED_DLLS, &mut out);
            scan_shared_dlls(SHARED_DLLS_WOW, &mut out);
        }
        Hive::Hkcu => {
            scan_uninstall(Hive::Hkcu, UNINSTALL, &mut out);
            scan_file_assoc(CLASSES, &mut out);
            scan_mru(EXPLORER, &mut out);
            user_path::scan(ENVIRONMENT, &mut out);
        }
    }
    out.retain(allowed);
    out
}

// ------------------------------------------------------------------ backup

fn reg_type(t: u32) -> RegType {
    use RegType::*;
    match t {
        1 => REG_SZ,
        2 => REG_EXPAND_SZ,
        3 => REG_BINARY,
        4 => REG_DWORD,
        5 => REG_DWORD_BIG_ENDIAN,
        6 => REG_LINK,
        7 => REG_MULTI_SZ,
        8 => REG_RESOURCE_LIST,
        9 => REG_FULL_RESOURCE_DESCRIPTOR,
        10 => REG_RESOURCE_REQUIREMENTS_LIST,
        11 => REG_QWORD,
        _ => REG_NONE,
    }
}

/// A key and all its subkeys, as sections, parents first.
fn export_tree(hive: Hive, path: &str, out: &mut Vec<Section>) -> io::Result<()> {
    let key = root(hive).open_subkey_with_flags(path, KEY_READ)?;
    let mut values = Vec::new();
    for item in key.enum_values() {
        let (name, v) = item?;
        values.push(Value {
            name,
            vtype: v.vtype as u32,
            bytes: v.bytes.into_owned(),
        });
    }
    out.push(Section {
        hive,
        path: path.to_string(),
        values,
    });
    let subkeys: Vec<String> = key.enum_keys().collect::<io::Result<_>>()?;
    for sub in subkeys {
        export_tree(hive, &format!(r"{path}\{sub}"), out)?;
    }
    Ok(())
}

fn export_entry(e: &RegEntry, out: &mut Vec<Section>) -> io::Result<()> {
    match &e.value {
        None => export_tree(e.hive, &e.key, out),
        Some(name) => {
            let key = root(e.hive).open_subkey_with_flags(&e.key, KEY_QUERY_VALUE)?;
            let v = key.get_raw_value(name)?;
            out.push(Section {
                hive: e.hive,
                path: e.key.clone(),
                values: vec![Value {
                    name: name.clone(),
                    vtype: v.vtype as u32,
                    bytes: v.bytes.into_owned(),
                }],
            });
            Ok(())
        }
    }
}

/// `registro-hkcu-20261212-103000.reg` (UTC).
fn backup_name(hive: Hive) -> String {
    let t = onlyclean_core::report::format_utc(now_unix());
    let stamp: String = t.chars().filter(char::is_ascii_digit).collect();
    format!(
        "registro-{}-{}-{}.reg",
        hive.short().to_ascii_lowercase(),
        &stamp[..8],
        &stamp[8..]
    )
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Writes the backup of `entries` into `dir` and returns its file name.
/// `path` is the user's PATH, when some of them are entries of it: the whole
/// value is saved, once.
fn write_backup(
    hive: Hive,
    entries: &[RegEntry],
    path: Option<&(String, UserPath)>,
    dir: &Path,
) -> io::Result<String> {
    let mut sections: Vec<Section> = path.iter().map(|(key, p)| p.section(key)).collect();
    for e in entries
        .iter()
        .filter(|e| e.category != RegCategory::UserPath)
    {
        export_entry(e, &mut sections)?;
    }
    std::fs::create_dir_all(dir)?;
    let comment = format!(
        "Backup di OnlyClean prima della pulizia del registro: {} {}.\n\
         Si ripristina da OnlyClean (scheda Registro, o `onlyclean registry restore`) \
         oppure con un doppio clic.",
        entries.len(),
        plural(entries.len(), "voce", "voci")
    );
    write_backup_bytes(
        dir,
        &backup_name(hive),
        &regfile::encode(&regfile::write(&sections, &comment)),
    )
}

/// Creates a unique backup without an exists-then-write race. Registry
/// cleanup can be requested concurrently by multiple service clients.
fn write_backup_bytes(dir: &Path, base_name: &str, bytes: &[u8]) -> io::Result<String> {
    let stem = base_name.strip_suffix(".reg").unwrap_or(base_name);
    for suffix in 0u64.. {
        let name = if suffix == 0 {
            base_name.to_owned()
        } else {
            format!("{stem}-{suffix}.reg")
        };
        let path = dir.join(&name);
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
        return Ok(name);
    }
    unreachable!("backup filename suffix space exhausted")
}

/// Backups in `dir`, newest first.
pub fn list_backups(dir: &Path) -> Vec<RegBackup> {
    let mut out: Vec<RegBackup> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let hive = if name.starts_with("registro-hklm-") {
                Hive::Hklm
            } else if name.starts_with("registro-hkcu-") {
                Hive::Hkcu
            } else {
                return None;
            };
            if !name.ends_with(".reg") {
                return None;
            }
            let created = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            let entries = std::fs::read(e.path())
                .ok()
                .and_then(|b| regfile::decode(&b).ok())
                .and_then(|t| {
                    t.lines()
                        .find_map(|l| l.strip_prefix("; Backup di OnlyClean")?.split(": ").nth(1))
                        .and_then(|n| n.split(' ').next()?.parse().ok())
                })
                .unwrap_or(0);
            Some(RegBackup {
                name,
                hive,
                created,
                entries,
            })
        })
        .collect();
    out.sort_by(|a, b| b.created.cmp(&a.created).then(b.name.cmp(&a.name)));
    out
}

// ------------------------------------------------------------------ clean

fn remove(e: &RegEntry) -> io::Result<()> {
    let hive = root(e.hive);
    match &e.value {
        None => hive.delete_subkey_all(&e.key),
        Some(name) => hive
            .open_subkey_with_flags(&e.key, KEY_SET_VALUE)?
            .delete_value(name),
    }
}

/// Backs up, then removes `entries` (all in `hive`, all on the allow list).
/// Nothing is removed if the backup cannot be written.
fn clean_entries(hive: Hive, entries: &[RegEntry], dir: &Path) -> io::Result<RegCleanResult> {
    let mut result = RegCleanResult::default();
    let entries: Vec<&RegEntry> = entries
        .iter()
        .filter(|e| {
            let ok = e.hive == hive && allowed(e);
            if !ok {
                result.failed.push((
                    e.id(),
                    t!(
                        "non consentito dalla protezione",
                        "not allowed by the guard"
                    ),
                ));
            }
            ok
        })
        .collect();
    if entries.is_empty() {
        return Ok(result);
    }
    let owned: Vec<RegEntry> = entries.iter().map(|e| (*e).clone()).collect();
    let (in_path, entries): (Vec<&RegEntry>, Vec<&RegEntry>) = entries
        .into_iter()
        .partition(|e| e.category == RegCategory::UserPath);
    let path = match in_path.first() {
        Some(e) => {
            let path = UserPath::read(&e.key)?.ok_or(io::ErrorKind::NotFound)?;
            Some((e.key.clone(), path))
        }
        None => None,
    };
    result.backup = Some(write_backup(hive, &owned, path.as_ref(), dir)?);
    if let Some((key, path)) = &path {
        // All in one go: the value is written once.
        let gone: Vec<&str> = in_path.iter().filter_map(|e| e.value.as_deref()).collect();
        let outcome = user_path::remove(key, path, &gone);
        for e in in_path {
            match &outcome {
                Ok(()) => result.removed.push(e.id()),
                Err(err) => result.failed.push((e.id(), err.to_string())),
            }
        }
    }
    for e in entries {
        match remove(e) {
            Ok(()) => result.removed.push(e.id()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => result.removed.push(e.id()),
            Err(err) => result.failed.push((e.id(), err.to_string())),
        }
    }
    Ok(result)
}

/// Removes the selected entries of `hive`, by id. A new scan runs first and
/// only what it still proposes is touched; the rest is reported as skipped.
pub fn clean(hive: Hive, ids: &[String], backup_dir: &Path) -> io::Result<RegCleanResult> {
    clean_selection(hive, ids, &[], backup_dir)
}

/// Like [`clean`], also removing every entry the new scan proposes in
/// `categories` (used when all of a category is selected, so a long list of
/// ids does not have to travel).
pub fn clean_selection(
    hive: Hive,
    ids: &[String],
    categories: &[RegCategory],
    backup_dir: &Path,
) -> io::Result<RegCleanResult> {
    let current = scan(hive);
    let found: HashSet<String> = current.iter().map(RegEntry::id).collect();
    let selected = select(current, ids, categories);
    let mut result = clean_entries(hive, &selected, backup_dir)?;
    result.skipped = ids
        .iter()
        .filter(|id| !found.contains(id.as_str()))
        .cloned()
        .collect();
    Ok(result)
}

/// The entries whose id is in `ids` or whose category is in `categories`.
fn select(entries: Vec<RegEntry>, ids: &[String], categories: &[RegCategory]) -> Vec<RegEntry> {
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    entries
        .into_iter()
        .filter(|e| categories.contains(&e.category) || wanted.contains(e.id().as_str()))
        .collect()
}

// ------------------------------------------------------------------ restore

/// Outcome of [`restore`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restored {
    /// Values written.
    pub values: usize,
    /// What the user should know, in the current language.
    pub notes: Vec<String>,
}

/// Restores a backup of `hive` written by [`clean`]: recreates its keys and
/// values.
pub fn restore(path: &Path, hive: Hive) -> io::Result<Restored> {
    let invalid = |m: String| io::Error::new(io::ErrorKind::InvalidData, m);
    let text = regfile::decode(&std::fs::read(path)?).map_err(invalid)?;
    let sections = regfile::parse(&text).map_err(invalid)?;
    for s in &sections {
        if s.hive != hive || !restorable(s.hive, &s.path) {
            return Err(invalid(t!(
                "il backup contiene una chiave non ripristinabile: {}\\{}",
                "the backup holds a key that cannot be restored: {}\\{}",
                s.hive.short(),
                s.path
            )));
        }
    }
    let mut restored = Restored::default();
    for s in &sections {
        if user_path::is_environment(&s.path) {
            for v in &s.values {
                let added = user_path::restore(&s.path, v)?;
                restored.values += 1;
                if !added.is_empty() {
                    restored.notes.push(t!(
                        "Il PATH era cambiato dopo il backup: le voci aggiunte restano, in fondo: {}",
                        "PATH had changed since the backup: the entries added stay, at the end: {}",
                        added.join("; ")
                    ));
                }
            }
            continue;
        }
        let (key, _) = root(s.hive).create_subkey(&s.path)?;
        for v in &s.values {
            key.set_raw_value(
                &v.name,
                &winreg::RegValue {
                    bytes: std::borrow::Cow::Borrowed(&v.bytes),
                    vtype: reg_type(v.vtype),
                },
            )?;
            restored.values += 1;
        }
    }
    Ok(restored)
}

/// Folder of the HKCU backups: `%LOCALAPPDATA%\OnlyClean\backups`.
pub fn user_backup_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("OnlyClean")
        .join("backups")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use winreg::enums::KEY_ALL_ACCESS;

    #[test]
    fn concurrent_backups_never_replace_existing_files() {
        const WRITERS: usize = 8;
        let dir = tempfile::tempdir().unwrap();
        let base = "registro-hklm-test.reg";
        std::fs::write(dir.path().join(base), b"existing backup").unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(WRITERS));
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let path = dir.path().to_owned();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let bytes = vec![writer as u8; 128];
                    barrier.wait();
                    let name = write_backup_bytes(&path, base, &bytes).unwrap();
                    (name, bytes)
                })
            })
            .collect();

        let results: Vec<_> = writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect();
        let mut names: Vec<_> = results.iter().map(|(name, _)| name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), WRITERS);
        assert_eq!(
            std::fs::read(dir.path().join(base)).unwrap(),
            b"existing backup"
        );
        for (name, expected) in results {
            assert_eq!(std::fs::read(dir.path().join(name)).unwrap(), expected);
        }
    }

    #[test]
    fn select_by_id_or_category() {
        let entry = |category, key: &str| RegEntry {
            category,
            hive: Hive::Hklm,
            key: key.into(),
            value: None,
            name: String::new(),
            reason: String::new(),
        };
        let all = vec![
            entry(RegCategory::SharedDlls, "A"),
            entry(RegCategory::SharedDlls, "B"),
            entry(RegCategory::AppPaths, "C"),
            entry(RegCategory::Uninstall, "D"),
        ];
        let keys = |v: Vec<RegEntry>| v.into_iter().map(|e| e.key).collect::<Vec<_>>();
        assert_eq!(
            keys(select(
                all.clone(),
                &[r"HKLM\C".into()],
                &[RegCategory::SharedDlls]
            )),
            ["A", "B", "C"]
        );
        assert_eq!(keys(select(all.clone(), &[], &[])), Vec::<String>::new());
        assert_eq!(keys(select(all, &[r"HKLM\D".into()], &[])), ["D"]);
    }

    /// A private tree under HKCU, removed at the end.
    pub(crate) struct TestKey(pub String);

    impl TestKey {
        pub fn new(tag: &str) -> TestKey {
            let path = format!("{TEST_PREFIX}{tag}-{}", std::process::id());
            let _ = root(Hive::Hkcu).delete_subkey_all(&path);
            root(Hive::Hkcu).create_subkey(&path).unwrap();
            TestKey(path)
        }
        pub fn key(&self, sub: &str) -> RegKey {
            root(Hive::Hkcu)
                .create_subkey(format!(r"{}\{sub}", self.0))
                .unwrap()
                .0
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = root(Hive::Hkcu).delete_subkey_all(&self.0);
        }
    }

    /// Every key and value under `path`, sorted, for comparisons.
    fn dump(path: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut sections = Vec::new();
        export_tree(Hive::Hkcu, path, &mut sections).unwrap();
        for s in sections {
            out.push(format!("[{}]", s.path));
            for v in s.values {
                out.push(format!("{}|{}|{}={:?}", s.path, v.name, v.vtype, v.bytes));
            }
        }
        out.sort();
        out
    }

    fn missing_exe() -> String {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        format!(r"{drive}\OnlyClean-test-{}\uninst.exe", std::process::id())
    }

    #[test]
    fn finds_orphans_but_spares_installer_and_live_programs() {
        let t = TestKey::new("uninst");
        let base = format!(r"{}\Uninstall", t.0);
        let windir = std::env::var("windir").unwrap();
        let k = t.key(r"Uninstall\Gone");
        k.set_value("DisplayName", &"Programma rimosso").unwrap();
        k.set_value("UninstallString", &format!("\"{}\" /S", missing_exe()))
            .unwrap();
        let k = t.key(r"Uninstall\Alive");
        k.set_value("UninstallString", &format!(r"{windir}\notepad.exe /S"))
            .unwrap();
        let k = t.key(r"Uninstall\Msi");
        k.set_value("UninstallString", &missing_exe()).unwrap();
        k.set_value("WindowsInstaller", &1u32).unwrap();
        let k = t.key(r"Uninstall\Removable");
        k.set_value("UninstallString", &r"\\server\share\x.exe")
            .unwrap();
        let k = t.key(r"Uninstall\StillHasFolder");
        k.set_value("UninstallString", &missing_exe()).unwrap();
        k.set_value("InstallLocation", &windir).unwrap();

        let mut out = Vec::new();
        scan_uninstall(Hive::Hkcu, &base, &mut out);
        let names: Vec<&str> = out.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Programma rimosso"]);
    }

    #[test]
    fn file_types_and_mru_lists() {
        let t = TestKey::new("classes");
        let base = format!(r"{}\Classes", t.0);
        t.key(r"Classes\oc.test\shell\open\command")
            .set_value("", &format!("\"{}\" \"%1\"", missing_exe()))
            .unwrap();
        t.key(r"Classes\CLSID\x\shell\open\command")
            .set_value("", &missing_exe())
            .unwrap();
        let k = t.key(r"Classes\oc.com\shell\open\command");
        k.set_value("", &missing_exe()).unwrap();
        k.set_value("DelegateExecute", &"{0000}").unwrap();
        let mut out = Vec::new();
        scan_file_assoc(&base, &mut out);
        assert_eq!(out.len(), 1);
        assert!(out[0].key.ends_with(r"oc.test\shell\open"));

        t.key(r"Explorer\RunMRU").set_value("a", &"cmd\\1").unwrap();
        t.key(r"Explorer\TypedPaths");
        let mut out = Vec::new();
        scan_mru(&format!(r"{}\Explorer", t.0), &mut out);
        assert_eq!(out.len(), 1, "empty lists are not proposed");
        assert!(["1 voce", "1 entry"].contains(&out[0].reason.as_str()));
    }

    #[test]
    fn backup_clean_restore_round_trip() {
        let t = TestKey::new("roundtrip");
        let a = t.key(r"Tree\A");
        a.set_value("", &r#"C:\x "y"\z.exe"#).unwrap();
        a.set_value("n", &42u32).unwrap();
        a.set_value("q", &7u64).unwrap();
        a.set_raw_value(
            "bin",
            &winreg::RegValue {
                bytes: vec![0, 1, 2, 255].into(),
                vtype: RegType::REG_BINARY,
            },
        )
        .unwrap();
        a.set_value("multi", &vec!["uno", "due"]).unwrap();
        a.set_raw_value(
            "exp",
            &winreg::RegValue {
                bytes: "%TEMP%\\x\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<u8>>()
                    .into(),
                vtype: RegType::REG_EXPAND_SZ,
            },
        )
        .unwrap();
        t.key(r"Tree\A\Sub\Deep")
            .set_value("città", &"già")
            .unwrap();
        t.key(r"Tree\Empty");
        let shared = t.key("Shared");
        shared.set_value(r"C:\gone.dll", &1u32).unwrap();
        shared.set_value(r"C:\keep.dll", &2u32).unwrap();

        let tree = format!(r"{}\Tree", t.0);
        let before = dump(&tree);
        let before_shared = dump(&format!(r"{}\Shared", t.0));
        let entries = vec![
            RegEntry {
                category: RegCategory::Uninstall,
                hive: Hive::Hkcu,
                key: tree.clone(),
                value: None,
                name: "t".into(),
                reason: String::new(),
            },
            RegEntry {
                category: RegCategory::SharedDlls,
                hive: Hive::Hkcu,
                key: format!(r"{}\Shared", t.0),
                value: Some(r"C:\gone.dll".into()),
                name: "t".into(),
                reason: String::new(),
            },
        ];
        let dir = tempfile::tempdir().unwrap();
        let result = clean_entries(Hive::Hkcu, &entries, dir.path()).unwrap();
        assert_eq!(result.removed.len(), 2, "{result:?}");
        assert!(root(Hive::Hkcu).open_subkey(&tree).is_err());
        let shared = root(Hive::Hkcu)
            .open_subkey_with_flags(format!(r"{}\Shared", t.0), KEY_ALL_ACCESS)
            .unwrap();
        assert!(shared.get_raw_value(r"C:\gone.dll").is_err());
        assert!(shared.get_raw_value(r"C:\keep.dll").is_ok());

        let backups = list_backups(dir.path());
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].entries, 2);
        assert_eq!(Some(&backups[0].name), result.backup.as_ref());

        let written = restore(&dir.path().join(&backups[0].name), Hive::Hkcu).unwrap();
        assert_eq!(written.values, 8);
        assert_eq!(dump(&tree), before, "keys back identical");
        assert_eq!(dump(&format!(r"{}\Shared", t.0)), before_shared);
    }

    #[test]
    fn allow_list() {
        let e = |category, hive, key: &str, value: Option<&str>| RegEntry {
            category,
            hive,
            key: key.into(),
            value: value.map(Into::into),
            name: String::new(),
            reason: String::new(),
        };
        use Hive::*;
        use RegCategory::*;
        assert!(allowed(&e(
            Uninstall,
            Hklm,
            &format!(r"{UNINSTALL}\Foo"),
            None
        )));
        assert!(allowed(&e(
            Uninstall,
            Hklm,
            &format!(r"{UNINSTALL_WOW}\Foo"),
            None
        )));
        assert!(
            !allowed(&e(Uninstall, Hklm, UNINSTALL, None)),
            "the list itself"
        );
        assert!(!allowed(&e(
            Uninstall,
            Hklm,
            &format!(r"{UNINSTALL}\Foo\Bar"),
            None
        )));
        assert!(!allowed(&e(
            Uninstall,
            Hklm,
            r"SYSTEM\CurrentControlSet\Services\x",
            None
        )));
        assert!(!allowed(&e(
            AppPaths,
            Hkcu,
            &format!(r"{APP_PATHS}\a.exe"),
            None
        )));
        assert!(allowed(&e(
            SharedDlls,
            Hklm,
            SHARED_DLLS,
            Some(r"C:\a.dll")
        )));
        assert!(
            !allowed(&e(SharedDlls, Hklm, SHARED_DLLS, None)),
            "never the whole key"
        );
        assert!(allowed(&e(
            FileAssoc,
            Hkcu,
            r"Software\Classes\.foo\shell\open",
            None
        )));
        assert!(!allowed(&e(
            FileAssoc,
            Hkcu,
            r"Software\Classes\CLSID\shell\open",
            None
        )));
        assert!(!allowed(&e(
            FileAssoc,
            Hklm,
            r"Software\Classes\.foo\shell\open",
            None
        )));
        assert!(allowed(&e(Mru, Hkcu, &format!(r"{EXPLORER}\RunMRU"), None)));
        assert!(!allowed(&e(Mru, Hkcu, EXPLORER, None)));
        assert!(!allowed(&e(
            Uninstall,
            Hklm,
            &format!(r"{UNINSTALL}\\x"),
            None
        )));
        assert!(!restorable(Hklm, r"SYSTEM\CurrentControlSet"));
        assert!(restorable(Hklm, &format!(r"{UNINSTALL}\Foo\Sub")));
        assert!(!restorable(Hkcu, r"Software\Classes\CLSID\{x}"));
    }

    /// Names outside ASCII, with a character across the length of one of the
    /// allowed keys: the check must answer, not panic.
    #[test]
    fn key_names_outside_ascii() {
        use Hive::*;
        assert!(restorable(Hkcu, r"Software\Classes\caffè.doc\shell\open"));
        assert!(restorable(Hklm, &format!(r"{APP_PATHS}\è.exe")));
        for base in [
            UNINSTALL,
            UNINSTALL_WOW,
            APP_PATHS,
            SHARED_DLLS,
            SHARED_DLLS_WOW,
            CLASSES,
        ] {
            // An "è" (two bytes) at every position around the end of the key.
            for cut in base.len() - 3..=base.len() {
                let odd = format!("{}èèè", &base[..cut]);
                assert!(!restorable(Hklm, &odd), "{odd}");
                assert!(!child_of(&odd, base), "{odd}");
            }
            for n in 0..80 {
                let name = format!(r"{APP_PATHS}\{}è.exe", "a".repeat(n));
                assert!(restorable(Hklm, &name), "{name}");
                child_of(&name, base);
                let class = format!(r"{CLASSES}\{}è\shell\open", "a".repeat(n));
                assert!(restorable(Hkcu, &class), "{class}");
                assert!(!restorable(Hklm, &class), "{class}");
            }
        }
        assert!(!restorable(Hkcu, r"Software\Classes\CLSID\è"));
    }

    #[test]
    fn command_lines() {
        assert_eq!(
            command_exe(r#""C:\Program Files\A\u.exe" /S"#),
            Some(PathBuf::from(r"C:\Program Files\A\u.exe"))
        );
        assert_eq!(
            command_exe(r"C:\Program Files\A\U.EXE /S"),
            Some(PathBuf::from(r"C:\Program Files\A\U.EXE"))
        );
        assert_eq!(command_exe("MsiExec.exe /X{1}"), None, "relative");
        assert_eq!(command_exe(r"\\srv\x.exe"), None, "network");
        assert_eq!(command_exe(""), None);
        assert!(command_exe(r"%SystemRoot%\notepad.exe").is_some());
    }

    #[test]
    fn commands_without_quotes() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("My App");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["remove.bat", "tool.exe", "odd name.v2"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let d = dir.display();
        for present in [
            format!(r"{d}\remove.bat /S"),
            format!(r"{d}\remove.bat C:\gone-onlyclean\x.exe"),
            format!(r"{d}\tool /S"),
            format!("\"{d}\\tool\" /S"),
            format!(r"{d}\odd name.v2 C:\gone-onlyclean\x.exe"),
        ] {
            assert_eq!(missing_program(&present), None, "{present}");
        }
        for (command, gone) in [
            (format!(r"{d}\gone.exe /S"), "gone.exe"),
            (format!(r"{d}\gone.exe,1"), "gone.exe"),
            (format!(r"{d}\gone.cmd C:\x y\z.exe"), "gone.cmd"),
            (format!("\"{d}\\gone.exe\" \"%1\""), "gone.exe"),
            (format!("{d}\\gone.exe \"%1\""), "gone.exe"),
        ] {
            assert_eq!(missing_program(&command), Some(dir.join(gone)), "{command}");
        }
        // No telling where the path ends.
        assert_eq!(missing_program(&format!(r"{d}\gone tool /S")), None);
    }

    #[test]
    fn never_calls_windows_files_missing() {
        let windir = std::env::var("windir").unwrap();
        assert!(!missing_on_fixed_drive(Path::new(&format!(
            r"{windir}\Microsoft.NET\Framework\v0.0.0\gone.dll"
        ))));
        assert!(!missing_on_fixed_drive(Path::new(
            r"C:\Program Files\WindowsApps\x\gone.exe"
        )));
        assert!(missing_on_fixed_drive(Path::new(&missing_exe())));
    }

    #[test]
    fn real_scan_only_proposes_allowed_entries() {
        // Read-only on the real registry.
        for hive in [Hive::Hkcu, Hive::Hklm] {
            assert!(scan(hive).iter().all(allowed));
        }
    }
}
