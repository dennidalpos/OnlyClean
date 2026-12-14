use crate::level::Level;
use serde::{Deserialize, Serialize};

/// Where a provider's paths live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Machine-wide paths (needs administrator / LocalSystem).
    System,
    /// Paths inside each user profile, expanded once per profile.
    PerUser,
}

/// How a provider is executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Walk the root folders and apply the filter.
    Folders,
    /// The user's recycle bin on every fixed drive.
    RecycleBin,
}

/// What to do with matching files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Delete permanently.
    #[default]
    Delete,
    /// Move to the recycle bin of the account running the clean.
    RecycleBin,
    /// Only count and list: never touch the files.
    ReportOnly,
}

/// File selection inside a provider's roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    /// Glob patterns (case-insensitive). Empty means every file. A pattern
    /// without `\` or `/` matches the file name, otherwise the path relative
    /// to the root.
    pub include: Vec<String>,
    /// Glob patterns excluded even when included.
    pub exclude: Vec<String>,
    /// Only files whose newest of creation/modification time is older.
    pub min_age_hours: u64,
    /// Only files at least this large.
    pub min_size_bytes: u64,
    /// Descend into subfolders.
    pub recursive: bool,
    /// Remove subfolders left empty (never the root itself).
    pub remove_empty_dirs: bool,
}

impl Default for Filter {
    fn default() -> Self {
        Filter {
            include: Vec::new(),
            exclude: Vec::new(),
            min_age_hours: 0,
            min_size_bytes: 0,
            recursive: true,
            remove_empty_dirs: false,
        }
    }
}

/// A cleaning category: built in, or created from a [`crate::CustomRule`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDef {
    pub id: String,
    pub name: String,
    pub description: String,
    pub scope: Scope,
    pub kind: Kind,
    /// Path templates with `%VAR%` variables and `*` wildcard segments.
    pub roots: Vec<String>,
    pub filter: Filter,
    /// Lowest level that enables it; `None` means only when enabled by hand.
    pub min_level: Option<Level>,
    pub action: Action,
    /// Built-in providers cannot be edited, only enabled or disabled.
    pub builtin: bool,
    /// A machine-wide (`System`) category that standard users may also clean
    /// through the service. Only custom rules set it, by the administrator's
    /// choice in the configuration; per-user categories ignore it.
    #[serde(default)]
    pub allow_users: bool,
}

impl ProviderDef {
    /// Whether a standard (non-administrator) caller may clean it via the service.
    pub fn standard_user_may_clean(&self) -> bool {
        self.scope == Scope::PerUser || self.allow_users
    }
}

/// Variables that are expanded once per user profile.
pub const PER_USER_VARS: [&str; 6] = [
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
    "TEMP",
    "TMP",
    "USERSID",
];

/// True when a path template refers to a user profile.
pub fn is_per_user_template(template: &str) -> bool {
    let upper = template.to_ascii_uppercase();
    PER_USER_VARS
        .iter()
        .any(|v| upper.contains(&format!("%{v}%")))
}

const HOUR: u64 = 1;
const DAY: u64 = 24 * HOUR;

struct B {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    scope: Scope,
    kind: Kind,
    roots: &'static [&'static str],
    /// Roots generated in code, after `roots` (e.g. browser × profile folder).
    more_roots: Vec<String>,
    include: &'static [&'static str],
    min_age_hours: u64,
    recursive: bool,
    remove_empty_dirs: bool,
    min_level: Option<Level>,
}

impl B {
    const fn folders(id: &'static str, name: &'static str, scope: Scope) -> B {
        B {
            id,
            name,
            description: "",
            scope,
            kind: Kind::Folders,
            roots: &[],
            more_roots: Vec::new(),
            include: &[],
            min_age_hours: 0,
            recursive: true,
            remove_empty_dirs: true,
            min_level: Some(Level::Standard),
        }
    }

    fn build(self) -> ProviderDef {
        ProviderDef {
            id: self.id.into(),
            name: self.name.into(),
            description: self.description.into(),
            scope: self.scope,
            kind: self.kind,
            roots: self
                .roots
                .iter()
                .map(|s| s.to_string())
                .chain(self.more_roots)
                .collect(),
            filter: Filter {
                include: self.include.iter().map(|s| s.to_string()).collect(),
                exclude: Vec::new(),
                min_age_hours: self.min_age_hours,
                min_size_bytes: 0,
                recursive: self.recursive,
                remove_empty_dirs: self.remove_empty_dirs,
            },
            min_level: self.min_level,
            action: Action::Delete,
            builtin: true,
            allow_users: false,
        }
    }
}

/// Chromium-based browsers (every release channel), below `%LOCALAPPDATA%`,
/// whose profiles are `User Data\<profile>`.
const CHROMIUM_BROWSERS: [&str; 11] = [
    r"Microsoft\Edge",
    r"Microsoft\Edge Beta",
    r"Microsoft\Edge Dev",
    r"Microsoft\Edge SxS",
    r"Google\Chrome",
    r"Google\Chrome Beta",
    r"Google\Chrome Dev",
    r"Google\Chrome SxS",
    r"BraveSoftware\Brave-Browser",
    r"BraveSoftware\Brave-Browser-Beta",
    "Vivaldi",
];

/// Disposable folders inside each Chromium profile: HTTP, script and GPU
/// shader caches. History, passwords, cookies and site data are elsewhere.
const CHROMIUM_PROFILE_CACHES: [&str; 6] = [
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
];

/// GPU shader caches shared by all the profiles of a Chromium browser.
const CHROMIUM_SHARED_CACHES: [&str; 2] = ["GrShaderCache", "ShaderCache"];

fn chromium_roots() -> Vec<String> {
    let mut out = Vec::new();
    for browser in CHROMIUM_BROWSERS {
        let data = format!(r"%LOCALAPPDATA%\{browser}\User Data");
        for cache in CHROMIUM_PROFILE_CACHES {
            out.push(format!(r"{data}\*\{cache}"));
        }
        for cache in CHROMIUM_SHARED_CACHES {
            out.push(format!(r"{data}\{cache}"));
        }
    }
    // Opera keeps only caches below %LOCALAPPDATA% ("Opera Stable",
    // "Opera GX Stable"...); its profile is in %APPDATA%.
    for cache in CHROMIUM_PROFILE_CACHES {
        out.push(format!(r"%LOCALAPPDATA%\Opera Software\*\{cache}"));
    }
    out
}

/// The built-in cleaning categories, in display order.
pub fn builtin_providers() -> Vec<ProviderDef> {
    use Scope::{PerUser, System};
    [
        B {
            description: "File temporanei dell'utente più vecchi di 24 ore.",
            roots: &[r"%LOCALAPPDATA%\Temp"],
            min_age_hours: DAY,
            min_level: Some(Level::Light),
            ..B::folders("user_temp", "Temp utente", PerUser)
        },
        B {
            description: "File temporanei di Windows, di SYSTEM (SystemTemp) e dei servizi di sistema più vecchi di 24 ore.",
            roots: &[
                r"%WINDIR%\Temp",
                r"%WINDIR%\SystemTemp",
                r"%WINDIR%\ServiceProfiles\LocalService\AppData\Local\Temp",
                r"%WINDIR%\ServiceProfiles\NetworkService\AppData\Local\Temp",
            ],
            min_age_hours: DAY,
            min_level: Some(Level::Light),
            ..B::folders("windows_temp", "Temp di Windows", System)
        },
        B {
            description: "Cache delle miniature di Esplora file (ricreata automaticamente).",
            roots: &[r"%LOCALAPPDATA%\Microsoft\Windows\Explorer"],
            include: &["thumbcache_*.db"],
            recursive: false,
            remove_empty_dirs: false,
            min_level: Some(Level::Light),
            ..B::folders("thumbnails", "Miniature", PerUser)
        },
        B {
            description: "Cache di Internet/WebView di Windows.",
            roots: &[r"%LOCALAPPDATA%\Microsoft\Windows\INetCache"],
            min_age_hours: DAY,
            ..B::folders("inet_cache", "Cache Internet di Windows", PerUser)
        },
        B {
            description: "Cache di Edge, Chrome, Brave, Vivaldi e Opera (tutti i profili e i canali Beta/Dev/Canary), comprese quelle degli shader. Cronologia, password e cookie non vengono toccati.",
            more_roots: chromium_roots(),
            ..B::folders("browser_chromium", "Cache Edge, Chrome e simili", PerUser)
        },
        B {
            description: "Cache di Mozilla Firefox (tutti i profili), compresa la cache di avvio.",
            roots: &[
                r"%LOCALAPPDATA%\Mozilla\Firefox\Profiles\*\cache2",
                r"%LOCALAPPDATA%\Mozilla\Firefox\Profiles\*\startupCache",
            ],
            ..B::folders("browser_firefox", "Cache Firefox", PerUser)
        },
        B {
            description: "Cache degli shader di DirectX e dei driver video NVIDIA, AMD e Intel (ricreate da giochi e app).",
            roots: &[
                r"%LOCALAPPDATA%\D3DSCache",
                r"%LOCALAPPDATA%\NVIDIA\DXCache",
                r"%LOCALAPPDATA%\NVIDIA\GLCache",
                r"%LOCALAPPDATA%\AMD\DxCache",
                r"%LOCALAPPDATA%\AMD\DxcCache",
                r"%LOCALAPPDATA%\AMD\VkCache",
                r"%LOCALAPPDATA%\AMD\GLCache",
                r"%USERPROFILE%\AppData\LocalLow\Intel\ShaderCache",
            ],
            ..B::folders("shader_cache", "Cache shader", PerUser)
        },
        B {
            description: "Cache e file temporanei delle app di Microsoft Store più vecchi di 24 ore (cartelle che Windows stesso può svuotare).",
            roots: &[
                r"%LOCALAPPDATA%\Packages\*\AC\INetCache",
                r"%LOCALAPPDATA%\Packages\*\AC\Temp",
                r"%LOCALAPPDATA%\Packages\*\TempState",
            ],
            min_age_hours: DAY,
            ..B::folders("store_apps", "Cache app di Microsoft Store", PerUser)
        },
        B {
            description: "Cache delle immagini di Desktop remoto (ricreata alla connessione successiva).",
            roots: &[r"%LOCALAPPDATA%\Microsoft\Terminal Server Client\Cache"],
            ..B::folders("rdp_cache", "Cache Desktop remoto", PerUser)
        },
        B {
            description: "Rapporti errori di Windows dell'utente.",
            roots: &[r"%LOCALAPPDATA%\Microsoft\Windows\WER"],
            ..B::folders("wer_user", "Segnalazione errori (utente)", PerUser)
        },
        B {
            description: "Rapporti errori di Windows di sistema.",
            roots: &[
                r"%PROGRAMDATA%\Microsoft\Windows\WER\ReportArchive",
                r"%PROGRAMDATA%\Microsoft\Windows\WER\ReportQueue",
                r"%PROGRAMDATA%\Microsoft\Windows\WER\Temp",
            ],
            ..B::folders("wer_system", "Segnalazione errori (sistema)", System)
        },
        B {
            description: "Cache di Ottimizzazione recapito (aggiornamenti condivisi in rete).",
            roots: &[r"%WINDIR%\ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache"],
            ..B::folders("delivery_optimization", "Ottimizzazione recapito", System)
        },
        B {
            description: "Log di manutenzione e aggiornamento di Windows più vecchi di 30 giorni.",
            roots: &[
                r"%WINDIR%\Logs\CBS",
                r"%WINDIR%\Logs\DISM",
                r"%WINDIR%\Logs\MoSetup",
                r"%WINDIR%\Logs\WindowsUpdate",
                r"%WINDIR%\Logs\waasmedic",
                r"%WINDIR%\Logs\SIH",
                r"%WINDIR%\Logs\NetSetup",
                r"%WINDIR%\Logs\DPX",
            ],
            include: &["*.log", "*.cab", "*.etl"],
            min_age_hours: 30 * DAY,
            remove_empty_dirs: false,
            ..B::folders("old_logs", "Log di sistema vecchi", System)
        },
        B {
            description: "Dump di arresti anomali di applicazioni e sistema.",
            roots: &[r"%LOCALAPPDATA%\CrashDumps"],
            include: &["*.dmp"],
            min_level: Some(Level::Deep),
            ..B::folders("crash_dumps_user", "Dump arresti (utente)", PerUser)
        },
        B {
            description: "Minidump e report del kernel.",
            roots: &[r"%WINDIR%\Minidump", r"%WINDIR%\LiveKernelReports"],
            include: &["*.dmp"],
            min_level: Some(Level::Deep),
            ..B::folders("crash_dumps_system", "Dump arresti (sistema)", System)
        },
        B {
            description: "Pacchetti di Windows Update già scaricati più vecchi di 10 giorni. Meglio eseguirlo all'avvio, prima che Windows Update parta.",
            roots: &[r"%WINDIR%\SoftwareDistribution\Download"],
            min_age_hours: 10 * DAY,
            min_level: Some(Level::Deep),
            ..B::folders("wu_download", "Download di Windows Update", System)
        },
        B {
            description: "Svuota il cestino su tutti i dischi fissi.",
            kind: Kind::RecycleBin,
            remove_empty_dirs: false,
            min_level: Some(Level::Deep),
            ..B::folders("recycle_bin", "Cestino", PerUser)
        },
        B {
            description: "Dati di Prefetch. Sconsigliato: rallenta i primi avvii delle applicazioni. Solo se attivato a mano.",
            roots: &[r"%WINDIR%\Prefetch"],
            include: &["*.pf"],
            recursive: false,
            remove_empty_dirs: false,
            min_level: None,
            ..B::folders("prefetch", "Prefetch", System)
        },
    ]
    .into_iter()
    .map(B::build)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn builtin_ids_are_unique() {
        let all = builtin_providers();
        let ids: HashSet<_> = all.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids.len(), all.len());
    }

    #[test]
    fn builtin_scopes_match_their_paths() {
        for p in builtin_providers() {
            for root in &p.roots {
                assert_eq!(
                    is_per_user_template(root),
                    p.scope == Scope::PerUser,
                    "{} has a root that does not match its scope: {root}",
                    p.id
                );
            }
        }
    }

    #[test]
    fn chromium_roots_cover_every_browser_and_no_profile_data() {
        let p = builtin_providers()
            .into_iter()
            .find(|p| p.id == "browser_chromium")
            .unwrap();
        for browser in CHROMIUM_BROWSERS {
            assert!(p.roots.iter().any(|r| r.contains(browser)), "{browser}");
        }
        assert!(p.roots.iter().any(|r| r.contains("Opera Software")));
        let unique: HashSet<_> = p.roots.iter().collect();
        assert_eq!(unique.len(), p.roots.len(), "no duplicate roots");
        // Every root ends in a cache folder, never a profile or User Data.
        for root in &p.roots {
            let last = root.rsplit('\\').next().unwrap();
            assert!(last.contains("Cache"), "{root}");
        }
    }

    #[test]
    fn folder_providers_have_roots() {
        for p in builtin_providers() {
            assert_eq!(p.kind == Kind::Folders, !p.roots.is_empty(), "{}", p.id);
        }
    }
}
