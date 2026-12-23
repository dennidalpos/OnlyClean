//! Model of the registry cleaning (phase 5): what a scan finds and what a
//! clean or a restore did. The Windows side is in `onlyclean-registry`.

use serde::{Deserialize, Serialize};

/// Kind of leftover found in the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegCategory {
    /// Uninstall entries of programs whose files are gone.
    Uninstall,
    /// App Paths pointing to a missing executable.
    AppPaths,
    /// SharedDLLs counters of missing files.
    SharedDlls,
    /// Open/edit commands of file types pointing to a missing executable.
    FileAssoc,
    /// Lists of recently used files and commands (privacy, not breakage).
    Mru,
    /// Entries of the user's PATH whose folder is gone. The entry's `value`
    /// is the PATH entry as written, not the name of a value.
    UserPath,
}

impl RegCategory {
    pub const ALL: [RegCategory; 6] = [
        RegCategory::Uninstall,
        RegCategory::AppPaths,
        RegCategory::SharedDlls,
        RegCategory::FileAssoc,
        RegCategory::Mru,
        RegCategory::UserPath,
    ];

    /// Name shown to the user, in the current language.
    pub fn label(self) -> &'static str {
        use onlyclean_i18n::pick;
        match self {
            RegCategory::Uninstall => pick("Disinstallazioni orfane", "Orphaned uninstall entries"),
            RegCategory::AppPaths => "App Paths",
            RegCategory::SharedDlls => "SharedDLLs",
            RegCategory::FileAssoc => pick("Associazioni di file", "File associations"),
            RegCategory::Mru => pick("Cronologia recenti (MRU)", "Recent items history (MRU)"),
            RegCategory::UserPath => pick("PATH dell'utente", "User PATH"),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            RegCategory::Uninstall => "uninstall",
            RegCategory::AppPaths => "app_paths",
            RegCategory::SharedDlls => "shared_dlls",
            RegCategory::FileAssoc => "file_assoc",
            RegCategory::Mru => "mru",
            RegCategory::UserPath => "user_path",
        }
    }

    pub fn from_id(id: &str) -> Option<RegCategory> {
        RegCategory::ALL.into_iter().find(|c| c.id() == id)
    }
}

/// Registry root of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hive {
    /// HKEY_LOCAL_MACHINE: changed only by an administrator, through the service.
    Hklm,
    /// HKEY_CURRENT_USER: changed by the user's own process.
    Hkcu,
}

impl Hive {
    pub fn short(self) -> &'static str {
        match self {
            Hive::Hklm => "HKLM",
            Hive::Hkcu => "HKCU",
        }
    }

    pub fn long(self) -> &'static str {
        match self {
            Hive::Hklm => "HKEY_LOCAL_MACHINE",
            Hive::Hkcu => "HKEY_CURRENT_USER",
        }
    }
}

/// One thing the scan proposes to remove: a whole key, or one value of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegEntry {
    pub category: RegCategory,
    pub hive: Hive,
    /// Path under the hive, e.g. `SOFTWARE\Microsoft\...\Uninstall\Foo`.
    pub key: String,
    /// `None`: the whole key with its subkeys; `Some`: only this value.
    pub value: Option<String>,
    /// What it is about: a program name, an extension, a list name.
    pub name: String,
    /// Why it is proposed: "C:\Foo\uninst.exe non esiste".
    pub reason: String,
}

impl RegEntry {
    /// Stable identifier, used to select entries: `HKLM\path` or
    /// `HKLM\path|value`.
    pub fn id(&self) -> String {
        match &self.value {
            None => format!("{}\\{}", self.hive.short(), self.key),
            Some(v) => format!("{}\\{}|{v}", self.hive.short(), self.key),
        }
    }

    pub fn needs_admin(&self) -> bool {
        self.hive == Hive::Hklm
    }
}

/// Outcome of a registry clean.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegCleanResult {
    /// Ids removed.
    pub removed: Vec<String>,
    /// Ids that could not be removed, with the error.
    pub failed: Vec<(String, String)>,
    /// Ids asked for that a new scan no longer proposes: left alone.
    pub skipped: Vec<String>,
    /// File name of the backup written before any change.
    pub backup: Option<String>,
}

/// A backup file that can be restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegBackup {
    /// File name, inside the backup folder.
    pub name: String,
    pub hive: Hive,
    /// Unix time, seconds.
    pub created: u64,
    /// Keys and values it holds.
    pub entries: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_categories() {
        let mut e = RegEntry {
            category: RegCategory::SharedDlls,
            hive: Hive::Hklm,
            key: r"SOFTWARE\X".into(),
            value: Some(r"C:\a.dll".into()),
            name: String::new(),
            reason: String::new(),
        };
        assert_eq!(e.id(), r"HKLM\SOFTWARE\X|C:\a.dll");
        assert!(e.needs_admin());
        e.value = None;
        e.hive = Hive::Hkcu;
        assert_eq!(e.id(), r"HKCU\SOFTWARE\X");
        for c in RegCategory::ALL {
            assert_eq!(RegCategory::from_id(c.id()), Some(c));
        }
    }
}
