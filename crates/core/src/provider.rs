use crate::level::Level;
use onlyclean_i18n::Lang;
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

/// Name and description of a built-in category in both languages.
#[derive(Debug, Clone, Copy)]
pub struct CategoryText {
    pub id: &'static str,
    pub it: (&'static str, &'static str),
    pub en: (&'static str, &'static str),
}

impl CategoryText {
    pub fn get(&self, lang: Lang) -> (&'static str, &'static str) {
        match lang {
            Lang::It => self.it,
            Lang::En => self.en,
        }
    }
}

/// Names and descriptions of the built-in categories, by id. Clients use it
/// to show a category in their own language, whatever language the service
/// wrote its report in.
pub static CATEGORY_TEXTS: &[CategoryText] = &[
    CategoryText {
        id: "user_temp",
        it: (
            "Temp utente",
            "File temporanei dell'utente più vecchi di 24 ore.",
        ),
        en: ("User temp", "User temporary files older than 24 hours."),
    },
    CategoryText {
        id: "windows_temp",
        it: (
            "Temp di Windows",
            "File temporanei di Windows, di SYSTEM (SystemTemp) e dei servizi di sistema più vecchi di 24 ore.",
        ),
        en: (
            "Windows temp",
            "Temporary files of Windows, of SYSTEM (SystemTemp) and of the system services older than 24 hours.",
        ),
    },
    CategoryText {
        id: "thumbnails",
        it: (
            "Miniature",
            "Cache delle miniature di Esplora file (ricreata automaticamente).",
        ),
        en: (
            "Thumbnails",
            "File Explorer thumbnail cache (rebuilt automatically).",
        ),
    },
    CategoryText {
        id: "icon_cache",
        it: (
            "Cache delle icone",
            "Cache delle icone di Esplora file (ricreata automaticamente). I file che Esplora file sta usando restano.",
        ),
        en: (
            "Icon cache",
            "File Explorer icon cache (rebuilt automatically). Files that File Explorer is using stay.",
        ),
    },
    CategoryText {
        id: "inet_cache",
        it: (
            "Cache Internet di Windows",
            "Cache di Internet/WebView di Windows.",
        ),
        en: (
            "Windows Internet cache",
            "Internet/WebView cache of Windows.",
        ),
    },
    CategoryText {
        id: "browser_chromium",
        it: (
            "Cache Edge, Chrome e simili",
            "Cache di Edge, Chrome, Brave, Vivaldi e Opera (tutti i profili e i canali Beta/Dev/Canary), comprese quelle degli shader, e statistiche d'uso temporanee. Cronologia, password e cookie non vengono toccati.",
        ),
        en: (
            "Edge, Chrome and similar caches",
            "Caches of Edge, Chrome, Brave, Vivaldi and Opera (every profile and the Beta/Dev/Canary channels), shader caches included, and temporary usage statistics. History, passwords and cookies are not touched.",
        ),
    },
    CategoryText {
        id: "browser_firefox",
        it: (
            "Cache Firefox",
            "Cache di Mozilla Firefox (tutti i profili), compresa la cache di avvio.",
        ),
        en: (
            "Firefox cache",
            "Mozilla Firefox cache (every profile), startup cache included.",
        ),
    },
    CategoryText {
        id: "mail_thunderbird",
        it: (
            "Cache Thunderbird",
            "Cache di Mozilla Thunderbird (tutti i profili), compresa la cache di avvio. Posta, rubriche, password e cookie non vengono toccati.",
        ),
        en: (
            "Thunderbird cache",
            "Mozilla Thunderbird cache (every profile), startup cache included. Mail, address books, passwords and cookies are not touched.",
        ),
    },
    CategoryText {
        id: "shader_cache",
        it: (
            "Cache shader",
            "Cache degli shader di DirectX e dei driver video NVIDIA, AMD e Intel (ricreate da giochi e app).",
        ),
        en: (
            "Shader cache",
            "Shader caches of DirectX and of the NVIDIA, AMD and Intel video drivers (rebuilt by games and apps).",
        ),
    },
    CategoryText {
        id: "store_apps",
        it: (
            "Cache app di Microsoft Store",
            "Cache e file temporanei delle app di Microsoft Store più vecchi di 24 ore (cartelle che Windows stesso può svuotare).",
        ),
        en: (
            "Microsoft Store app caches",
            "Caches and temporary files of Microsoft Store apps older than 24 hours (folders Windows itself may empty).",
        ),
    },
    CategoryText {
        id: "webview_apps",
        it: (
            "Cache web delle app dello Store",
            "Cache delle app di Microsoft Store basate su WebView2, come WhatsApp e Teams. Chat, accessi e altri dati non vengono toccati.",
        ),
        en: (
            "Store app web caches",
            "Caches of the Microsoft Store apps built on WebView2, such as WhatsApp and Teams. Chats, sign-ins and other data are not touched.",
        ),
    },
    CategoryText {
        id: "rdp_cache",
        it: (
            "Cache Desktop remoto",
            "Cache delle immagini di Desktop remoto (ricreata alla connessione successiva).",
        ),
        en: (
            "Remote Desktop cache",
            "Remote Desktop bitmap cache (rebuilt at the next connection).",
        ),
    },
    CategoryText {
        id: "wer_user",
        it: (
            "Segnalazione errori (utente)",
            "Rapporti errori di Windows dell'utente.",
        ),
        en: (
            "Error reporting (user)",
            "Windows Error Reporting files of the user.",
        ),
    },
    CategoryText {
        id: "wer_system",
        it: (
            "Segnalazione errori (sistema)",
            "Rapporti errori di Windows di sistema.",
        ),
        en: (
            "Error reporting (system)",
            "System Windows Error Reporting files.",
        ),
    },
    CategoryText {
        id: "delivery_optimization",
        it: (
            "Ottimizzazione recapito",
            "Cache di Ottimizzazione recapito (aggiornamenti condivisi in rete).",
        ),
        en: (
            "Delivery Optimization",
            "Delivery Optimization cache (updates shared over the network).",
        ),
    },
    CategoryText {
        id: "old_logs",
        it: (
            "Log di sistema vecchi",
            "Log di manutenzione e aggiornamento di Windows più vecchi di 30 giorni.",
        ),
        en: (
            "Old system logs",
            "Windows servicing and update logs older than 30 days.",
        ),
    },
    CategoryText {
        id: "cloud_logs",
        it: (
            "Log di OneDrive e Google Drive",
            "Log dei programmi OneDrive e Google Drive più vecchi di 30 giorni. I file sincronizzati non vengono toccati.",
        ),
        en: (
            "OneDrive and Google Drive logs",
            "Logs of the OneDrive and Google Drive programs older than 30 days. Synced files are not touched.",
        ),
    },
    CategoryText {
        id: "crash_dumps_user",
        it: (
            "Dump arresti (utente)",
            "Dump di arresti anomali di applicazioni e sistema.",
        ),
        en: (
            "Crash dumps (user)",
            "Crash dumps of applications and the system.",
        ),
    },
    CategoryText {
        id: "crash_dumps_system",
        it: (
            "Dump arresti (sistema)",
            "Dump completo (MEMORY.DMP), minidump e report del kernel.",
        ),
        en: (
            "Crash dumps (system)",
            "Full dump (MEMORY.DMP), kernel minidumps and reports.",
        ),
    },
    CategoryText {
        id: "wu_download",
        it: (
            "Download di Windows Update",
            "Pacchetti di Windows Update già scaricati più vecchi di 10 giorni. Meglio eseguirlo all'avvio, prima che Windows Update parta.",
        ),
        en: (
            "Windows Update downloads",
            "Windows Update packages already downloaded, older than 10 days. Best run at startup, before Windows Update starts.",
        ),
    },
    CategoryText {
        id: "nvidia_installers",
        it: (
            "Installer NVIDIA scaricati",
            "Driver NVIDIA scaricati o estratti da più di 30 giorni. Il driver installato e i file per ripararlo o disinstallarlo non vengono toccati.",
        ),
        en: (
            "NVIDIA installer downloads",
            "NVIDIA drivers downloaded or extracted more than 30 days ago. The installed driver and the files to repair or uninstall it are not touched.",
        ),
    },
    CategoryText {
        id: "recycle_bin",
        it: ("Cestino", "Svuota il cestino su tutti i dischi fissi."),
        en: (
            "Recycle bin",
            "Empties the recycle bin on every fixed drive.",
        ),
    },
    CategoryText {
        id: "npm_cache",
        it: (
            "Cache npm",
            "Pacchetti scaricati da npm (Node.js), riscaricati alla prossima installazione. Meglio con npm fermo. Solo se attivata a mano.",
        ),
        en: (
            "npm cache",
            "Packages downloaded by npm (Node.js), downloaded again at the next install. Best while npm is not running. Only when enabled by hand.",
        ),
    },
    CategoryText {
        id: "prefetch",
        it: (
            "Prefetch",
            "Dati di Prefetch. Sconsigliato: rallenta i primi avvii delle applicazioni. Solo se attivato a mano.",
        ),
        en: (
            "Prefetch",
            "Prefetch data. Not recommended: the first start of each application gets slower. Only when enabled by hand.",
        ),
    },
];

/// Name and description of a built-in category in `lang`.
pub fn category_text(id: &str, lang: Lang) -> Option<(&'static str, &'static str)> {
    CATEGORY_TEXTS
        .iter()
        .find(|t| t.id == id)
        .map(|t| t.get(lang))
}

/// Name of a category in the current language: the built-in name for a
/// built-in id, `fallback` (a custom rule's own name) otherwise.
pub fn category_name<'a>(id: &str, fallback: &'a str) -> std::borrow::Cow<'a, str> {
    match category_text(id, onlyclean_i18n::current()) {
        Some((name, _)) => name.into(),
        None => fallback.into(),
    }
}

struct B {
    id: &'static str,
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
    const fn folders(id: &'static str, scope: Scope) -> B {
        B {
            id,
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
        let (name, description) =
            category_text(self.id, onlyclean_i18n::current()).unwrap_or((self.id, ""));
        ProviderDef {
            id: self.id.into(),
            name: name.into(),
            description: description.into(),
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

/// Single files at a fixed path that a built-in category cleans besides its
/// folders. They sit in a folder that can never be a root, such as
/// `%WINDIR%`, so they are listed here, in code: no configuration or custom
/// rule can add one.
pub fn builtin_files(id: &str) -> &'static [&'static str] {
    match id {
        "crash_dumps_system" => &[r"%WINDIR%\MEMORY.DMP"],
        _ => &[],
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

/// Usage statistics a Chromium browser has yet to send, next to the profiles.
const CHROMIUM_METRICS: &str = "BrowserMetrics";

fn chromium_roots() -> Vec<String> {
    let mut out = Vec::new();
    for browser in CHROMIUM_BROWSERS {
        let data = format!(r"%LOCALAPPDATA%\{browser}\User Data");
        for cache in CHROMIUM_PROFILE_CACHES {
            out.push(format!(r"{data}\*\{cache}"));
        }
        for cache in CHROMIUM_SHARED_CACHES.into_iter().chain([CHROMIUM_METRICS]) {
            out.push(format!(r"{data}\{cache}"));
        }
    }
    // Opera keeps only caches below %LOCALAPPDATA% ("Opera Stable",
    // "Opera GX Stable"...); its profile is in %APPDATA%. Current versions
    // have a profile folder such as "Default" below the channel, like the
    // other browsers; older ones keep the caches in the channel folder.
    for cache in CHROMIUM_PROFILE_CACHES {
        out.push(format!(r"%LOCALAPPDATA%\Opera Software\*\{cache}"));
        out.push(format!(r"%LOCALAPPDATA%\Opera Software\*\*\{cache}"));
    }
    out
}

/// Where a Store app keeps the data of its WebView2, below its package.
const WEBVIEW_FOLDERS: [&str; 3] = [
    r"LocalCache\EBWebView",
    r"LocalState\EBWebView",
    // Teams.
    r"LocalCache\Microsoft\MSTeams\EBWebView",
];

/// WebView2 is Edge inside an app: the same caches as a Chromium browser,
/// next to the app's own data (IndexedDB, Service Worker...).
fn webview_roots() -> Vec<String> {
    let mut out = Vec::new();
    for folder in WEBVIEW_FOLDERS {
        let data = format!(r"%LOCALAPPDATA%\Packages\*\{folder}");
        for cache in CHROMIUM_PROFILE_CACHES {
            out.push(format!(r"{data}\*\{cache}"));
        }
        for cache in CHROMIUM_SHARED_CACHES.into_iter().chain([CHROMIUM_METRICS]) {
            out.push(format!(r"{data}\{cache}"));
        }
    }
    out
}

/// The built-in cleaning categories, in display order, with names and
/// descriptions in the current language.
pub fn builtin_providers() -> Vec<ProviderDef> {
    use Scope::{PerUser, System};
    [
        B {
            roots: &[r"%LOCALAPPDATA%\Temp"],
            min_age_hours: DAY,
            min_level: Some(Level::Light),
            ..B::folders("user_temp", PerUser)
        },
        B {
            roots: &[
                r"%WINDIR%\Temp",
                r"%WINDIR%\SystemTemp",
                r"%WINDIR%\ServiceProfiles\LocalService\AppData\Local\Temp",
                r"%WINDIR%\ServiceProfiles\NetworkService\AppData\Local\Temp",
            ],
            min_age_hours: DAY,
            min_level: Some(Level::Light),
            ..B::folders("windows_temp", System)
        },
        B {
            roots: &[r"%LOCALAPPDATA%\Microsoft\Windows\Explorer"],
            include: &["thumbcache_*.db"],
            recursive: false,
            remove_empty_dirs: false,
            min_level: Some(Level::Light),
            ..B::folders("thumbnails", PerUser)
        },
        B {
            roots: &[r"%LOCALAPPDATA%\Microsoft\Windows\Explorer"],
            include: &["iconcache_*.db"],
            recursive: false,
            remove_empty_dirs: false,
            ..B::folders("icon_cache", PerUser)
        },
        B {
            roots: &[r"%LOCALAPPDATA%\Microsoft\Windows\INetCache"],
            min_age_hours: DAY,
            ..B::folders("inet_cache", PerUser)
        },
        B {
            more_roots: chromium_roots(),
            ..B::folders("browser_chromium", PerUser)
        },
        B {
            roots: &[
                r"%LOCALAPPDATA%\Mozilla\Firefox\Profiles\*\cache2",
                r"%LOCALAPPDATA%\Mozilla\Firefox\Profiles\*\startupCache",
            ],
            ..B::folders("browser_firefox", PerUser)
        },
        B {
            roots: &[
                r"%LOCALAPPDATA%\Thunderbird\Profiles\*\cache2",
                r"%LOCALAPPDATA%\Thunderbird\Profiles\*\startupCache",
            ],
            ..B::folders("mail_thunderbird", PerUser)
        },
        B {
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
            ..B::folders("shader_cache", PerUser)
        },
        B {
            roots: &[
                r"%LOCALAPPDATA%\Packages\*\AC\INetCache",
                r"%LOCALAPPDATA%\Packages\*\AC\Temp",
                r"%LOCALAPPDATA%\Packages\*\TempState",
            ],
            min_age_hours: DAY,
            ..B::folders("store_apps", PerUser)
        },
        B {
            more_roots: webview_roots(),
            ..B::folders("webview_apps", PerUser)
        },
        B {
            roots: &[r"%LOCALAPPDATA%\Microsoft\Terminal Server Client\Cache"],
            ..B::folders("rdp_cache", PerUser)
        },
        B {
            roots: &[r"%LOCALAPPDATA%\Microsoft\Windows\WER"],
            ..B::folders("wer_user", PerUser)
        },
        B {
            roots: &[
                r"%PROGRAMDATA%\Microsoft\Windows\WER\ReportArchive",
                r"%PROGRAMDATA%\Microsoft\Windows\WER\ReportQueue",
                r"%PROGRAMDATA%\Microsoft\Windows\WER\Temp",
            ],
            ..B::folders("wer_system", System)
        },
        B {
            roots: &[r"%WINDIR%\ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache"],
            ..B::folders("delivery_optimization", System)
        },
        B {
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
            ..B::folders("old_logs", System)
        },
        // By name: the OneDrive folder also holds the keys that decode its
        // logs and small databases, and Drive's logs have no extension.
        B {
            roots: &[
                r"%LOCALAPPDATA%\Microsoft\OneDrive\logs",
                r"%LOCALAPPDATA%\Microsoft\OneDrive\setup\logs",
                r"%LOCALAPPDATA%\Google\DriveFS\Logs",
            ],
            include: &[
                "*.odl",
                "*.odlgz",
                "*.odlsent",
                "*.aodl",
                "*.log",
                "structured_log_*",
                "drive_fs*.txt",
            ],
            min_age_hours: 30 * DAY,
            remove_empty_dirs: false,
            ..B::folders("cloud_logs", PerUser)
        },
        B {
            roots: &[r"%LOCALAPPDATA%\CrashDumps"],
            include: &["*.dmp"],
            min_level: Some(Level::Deep),
            ..B::folders("crash_dumps_user", PerUser)
        },
        B {
            roots: &[r"%WINDIR%\Minidump", r"%WINDIR%\LiveKernelReports"],
            include: &["*.dmp"],
            min_level: Some(Level::Deep),
            ..B::folders("crash_dumps_system", System)
        },
        B {
            roots: &[r"%WINDIR%\SoftwareDistribution\Download"],
            min_age_hours: 10 * DAY,
            min_level: Some(Level::Deep),
            ..B::folders("wu_download", System)
        },
        // GeForce Experience, NVIDIA App and the installer's own extraction
        // folder. Never `Installer2` in Program Files: repairing and removing
        // the driver need it (and the guard refuses it).
        B {
            roots: &[
                r"%PROGRAMDATA%\NVIDIA Corporation\Downloader\*",
                r"%PROGRAMDATA%\NVIDIA Corporation\NVIDIA App\UpdateFramework\ota-artifacts",
                r"%SYSTEMDRIVE%\NVIDIA\DisplayDriver",
            ],
            min_age_hours: 30 * DAY,
            min_level: Some(Level::Deep),
            ..B::folders("nvidia_installers", System)
        },
        B {
            kind: Kind::RecycleBin,
            remove_empty_dirs: false,
            min_level: Some(Level::Deep),
            ..B::folders("recycle_bin", PerUser)
        },
        // Whole, with no minimum age: its index must not point to packages
        // that are gone.
        B {
            roots: &[r"%LOCALAPPDATA%\npm-cache\_cacache"],
            min_level: None,
            ..B::folders("npm_cache", PerUser)
        },
        B {
            roots: &[r"%WINDIR%\Prefetch"],
            include: &["*.pf"],
            recursive: false,
            remove_empty_dirs: false,
            min_level: None,
            ..B::folders("prefetch", System)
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
        // Opera, with and without a profile folder below the channel.
        for cache in CHROMIUM_PROFILE_CACHES {
            for folders in ["*", r"*\*"] {
                let root = format!(r"%LOCALAPPDATA%\Opera Software\{folders}\{cache}");
                assert!(p.roots.contains(&root), "{root}");
            }
        }
        let unique: HashSet<_> = p.roots.iter().collect();
        assert_eq!(unique.len(), p.roots.len(), "no duplicate roots");
        // Every root ends in a cache or metrics folder, never a profile or User Data.
        for root in &p.roots {
            let last = root.rsplit('\\').next().unwrap();
            assert!(last.contains("Cache") || last == CHROMIUM_METRICS, "{root}");
        }
    }

    fn provider(id: &str) -> ProviderDef {
        builtin_providers()
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
    }

    /// The whole package cache and nothing else of npm, only by hand.
    #[test]
    fn npm_cache_is_manual_and_whole() {
        let p = provider("npm_cache");
        assert_eq!(p.min_level, None);
        assert_eq!(p.roots, [r"%LOCALAPPDATA%\npm-cache\_cacache"]);
        assert_eq!(p.filter.min_age_hours, 0);
        assert!(p.filter.include.is_empty() && p.filter.recursive);
    }

    /// Mail lives in %APPDATA%: only the two cache folders are listed.
    #[test]
    fn thunderbird_roots_are_caches_only() {
        let p = provider("mail_thunderbird");
        assert_eq!(p.min_level, Some(Level::Standard));
        for root in &p.roots {
            assert!(root.starts_with(r"%LOCALAPPDATA%\Thunderbird\Profiles\*\"));
            assert!(root.ends_with(r"\cache2") || root.ends_with(r"\startupCache"));
        }
    }

    /// The only single file is the full memory dump, machine-wide.
    #[test]
    fn single_files_are_only_the_memory_dump() {
        for p in builtin_providers() {
            let files = builtin_files(&p.id);
            if p.id == "crash_dumps_system" {
                assert_eq!(files, [r"%WINDIR%\MEMORY.DMP"]);
                assert_eq!((p.scope, p.min_level), (Scope::System, Some(Level::Deep)));
            } else {
                assert!(files.is_empty(), "{}", p.id);
            }
        }
        assert!(builtin_files("custom:crash_dumps_system").is_empty());
    }

    /// Same folder, separate files and levels.
    #[test]
    fn icons_and_thumbnails_share_a_folder_but_no_file() {
        let (icons, thumbs) = (provider("icon_cache"), provider("thumbnails"));
        assert_eq!(icons.roots, thumbs.roots);
        assert_eq!(icons.filter.include, ["iconcache_*.db"]);
        assert_eq!(thumbs.filter.include, ["thumbcache_*.db"]);
        assert!(!icons.filter.recursive);
        assert_eq!(icons.min_level, Some(Level::Standard));
        assert_eq!(thumbs.min_level, Some(Level::Light));
    }

    #[test]
    fn cloud_logs_are_old_log_files_only() {
        let p = provider("cloud_logs");
        assert_eq!(p.filter.min_age_hours, 30 * 24);
        assert_eq!(p.min_level, Some(Level::Standard));
        assert!(!p.filter.remove_empty_dirs);
        assert!(
            p.roots
                .iter()
                .all(|r| r.to_ascii_lowercase().ends_with(r"\logs"))
        );
    }

    #[test]
    fn nvidia_installers_never_reach_the_installed_driver() {
        let p = provider("nvidia_installers");
        assert_eq!(p.min_level, Some(Level::Deep));
        assert_eq!(p.filter.min_age_hours, 30 * 24);
        for root in &p.roots {
            assert!(!root.to_ascii_lowercase().contains("program files"));
            assert!(!root.to_ascii_lowercase().contains("installer2"));
        }
    }

    #[test]
    fn webview_roots_are_caches_inside_a_package() {
        let p = provider("webview_apps");
        assert_eq!(p.min_level, Some(Level::Standard));
        for root in &p.roots {
            assert!(
                root.starts_with(r"%LOCALAPPDATA%\Packages\*\Local"),
                "{root}"
            );
            assert!(root.contains(r"\EBWebView\"), "{root}");
            let last = root.rsplit('\\').next().unwrap();
            assert!(last.contains("Cache") || last == CHROMIUM_METRICS, "{root}");
        }
    }

    #[test]
    fn every_builtin_has_texts_in_both_languages() {
        let ids: HashSet<String> = builtin_providers().into_iter().map(|p| p.id).collect();
        let texts: HashSet<String> = CATEGORY_TEXTS.iter().map(|t| t.id.to_string()).collect();
        assert_eq!(ids, texts);
        assert_eq!(texts.len(), CATEGORY_TEXTS.len(), "no duplicate ids");
        for t in CATEGORY_TEXTS {
            for lang in [Lang::It, Lang::En] {
                let (name, description) = t.get(lang);
                assert!(
                    !name.is_empty() && !description.is_empty(),
                    "{} {lang:?}",
                    t.id
                );
            }
            assert_ne!(t.it.1, t.en.1, "{}: description not translated", t.id);
        }
        assert_eq!(category_name("custom:x", "Mine"), "Mine");
    }

    #[test]
    fn folder_providers_have_roots() {
        for p in builtin_providers() {
            assert_eq!(p.kind == Kind::Folders, !p.roots.is_empty(), "{}", p.id);
        }
    }
}
