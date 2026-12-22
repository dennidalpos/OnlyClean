use crate::level::Level;
use crate::provider::{
    Action, Filter, Kind, ProviderDef, Scope, builtin_providers, is_per_user_template,
};
use onlyclean_i18n::{pick, t};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug)]
pub enum ConfigError {
    Read {
        path: String,
        source: std::io::Error,
    },
    Write {
        path: String,
        source: std::io::Error,
    },
    Parse(toml::de::Error),
    Invalid(String),
}

/// In the current language (see `onlyclean-i18n`).
impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&match self {
            ConfigError::Read { path, source } => t!(
                "impossibile leggere {path}: {source}",
                "cannot read {path}: {source}"
            ),
            ConfigError::Write { path, source } => t!(
                "impossibile scrivere {path}: {source}",
                "cannot write {path}: {source}"
            ),
            ConfigError::Parse(e) => t!(
                "configurazione non valida: {e}",
                "invalid configuration: {e}"
            ),
            ConfigError::Invalid(m) => t!(
                "configurazione non valida: {m}",
                "invalid configuration: {m}"
            ),
        })
    }
}

/// No `source()`: the message above already includes the cause, and error
/// printers that walk the chain (`{:#}` of anyhow) would repeat it.
impl std::error::Error for ConfigError {}

impl From<toml::de::Error> for ConfigError {
    fn from(e: toml::de::Error) -> Self {
        ConfigError::Parse(e)
    }
}

fn builtin_ids() -> Vec<String> {
    builtin_providers().into_iter().map(|p| p.id).collect()
}

/// When the service runs an automatic clean. Edited from the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Triggers {
    /// At system start, before users log on.
    pub on_boot: bool,
    /// For each user who logs on (their own profile only).
    pub on_logon: bool,
    /// Every N hours while the machine is running.
    pub interval_hours: Option<u32>,
    /// When free space on the system drive falls below this percentage.
    pub low_disk_free_percent: Option<u8>,
}

impl Default for Triggers {
    fn default() -> Self {
        Triggers {
            on_boot: true,
            on_logon: false,
            interval_hours: None,
            low_disk_free_percent: None,
        }
    }
}

/// A folder the user added, with its own rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CustomRule {
    pub name: String,
    pub enabled: bool,
    /// Folder path; may use `%VAR%` and `*` wildcard segments.
    pub path: String,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub min_age_days: u32,
    pub min_size_kb: u64,
    pub recursive: bool,
    pub remove_empty_dirs: bool,
    pub action: Action,
    /// Fixed (machine-wide) path that standard users may clean through the
    /// service too. Without it only elevated administrators clean it.
    /// Ignored for paths inside user profiles, which everyone cleans for
    /// themselves.
    pub allow_users: bool,
}

impl Default for CustomRule {
    fn default() -> Self {
        CustomRule {
            name: String::new(),
            enabled: true,
            path: String::new(),
            include: Vec::new(),
            exclude: Vec::new(),
            min_age_days: 0,
            min_size_kb: 0,
            recursive: true,
            remove_empty_dirs: false,
            action: Action::ReportOnly,
            allow_users: false,
        }
    }
}

impl CustomRule {
    pub fn id(&self) -> String {
        let mut slug = String::new();
        for c in self.name.chars() {
            if c.is_alphanumeric() {
                // Lower case can add a combining mark ('İ' gives "i" and a
                // dot above), which does not belong in an id.
                slug.extend(c.to_lowercase().filter(|l| l.is_alphanumeric()));
            } else {
                slug.push('_');
            }
        }
        format!("custom:{slug}")
    }

    pub fn to_provider(&self) -> ProviderDef {
        let scope = if is_per_user_template(&self.path) {
            Scope::PerUser
        } else {
            Scope::System
        };
        ProviderDef {
            id: self.id(),
            name: self.name.clone(),
            description: t!(
                "Cartella personalizzata: {}",
                "Custom folder: {}",
                self.path
            ),
            scope,
            allow_users: self.allow_users && scope == Scope::System,
            kind: Kind::Folders,
            roots: vec![self.path.clone()],
            filter: Filter {
                include: self.include.clone(),
                exclude: self.exclude.clone(),
                min_age_hours: u64::from(self.min_age_days) * 24,
                min_size_bytes: self.min_size_kb.saturating_mul(1024),
                recursive: self.recursive,
                remove_empty_dirs: self.remove_empty_dirs,
            },
            min_level: None,
            action: self.action,
            builtin: false,
        }
    }
}

/// Machine configuration, stored in `%ProgramData%\OnlyClean\config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub level: Level,
    /// Per-provider overrides of the level: `id = true|false`.
    pub providers: BTreeMap<String, bool>,
    /// Files in use are deleted at the next restart instead of being skipped.
    pub schedule_locked_on_reboot: bool,
    pub triggers: Triggers,
    #[serde(rename = "custom_rule")]
    pub custom_rules: Vec<CustomRule>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            level: Level::Standard,
            providers: BTreeMap::new(),
            schedule_locked_on_reboot: false,
            triggers: Triggers::default(),
            custom_rules: Vec::new(),
        }
    }
}

impl Config {
    /// Parses and validates a configuration. Entries of `[providers]` that
    /// are not built-in categories (renamed or removed by another version)
    /// are dropped instead of invalidating the whole file:
    /// [`Config::unknown_providers`] lists them for a warning.
    pub fn from_toml(text: &str) -> Result<Config, ConfigError> {
        let mut config: Config = toml::from_str(text)?;
        let known = builtin_ids();
        config.providers.retain(|id, _| known.contains(id));
        config.validate()?;
        Ok(config)
    }

    /// The `[providers]` entries of `text` that [`Config::from_toml`] drops
    /// because no built-in category has that id.
    pub fn unknown_providers(text: &str) -> Vec<String> {
        let Ok(table) = toml::from_str::<toml::Table>(text) else {
            return Vec::new();
        };
        let known = builtin_ids();
        table
            .get("providers")
            .and_then(toml::Value::as_table)
            .map(|p| {
                p.keys()
                    .filter(|id| !known.contains(*id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Like [`Config::from_toml`], but a file without `level` gets
    /// `default_level` (the level chosen at install time) instead of
    /// [`Level::Standard`].
    pub fn from_toml_with_default_level(
        text: &str,
        default_level: Level,
    ) -> Result<Config, ConfigError> {
        let mut config = Config::from_toml(text)?;
        let table: toml::Table = toml::from_str(text)?;
        if !table.contains_key("level") {
            config.level = default_level;
        }
        Ok(config)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("config is always serializable")
    }

    /// Reads the file, or returns the defaults when it does not exist.
    pub fn load_or_default(path: &Path) -> Result<Config, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::from_toml(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(source) => Err(ConfigError::Read {
                path: path.display().to_string(),
                source,
            }),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let err = |source| ConfigError::Write {
            path: path.display().to_string(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        // Write then rename, so a crash never leaves a half-written config.
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, self.to_toml()).map_err(err)?;
        std::fs::rename(&tmp, path).map_err(err)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let known = builtin_ids();
        for id in self.providers.keys() {
            if !known.contains(id) {
                return Err(ConfigError::Invalid(t!(
                    "categoria sconosciuta in [providers]: {id}",
                    "unknown category in [providers]: {id}"
                )));
            }
        }
        let mut ids = Vec::new();
        for rule in &self.custom_rules {
            if rule.name.trim().is_empty() {
                return Err(ConfigError::Invalid(
                    pick(
                        "una cartella personalizzata non ha nome",
                        "a custom folder has no name",
                    )
                    .into(),
                ));
            }
            if rule.path.trim().is_empty() {
                return Err(ConfigError::Invalid(t!(
                    "la regola \"{}\" non ha percorso",
                    "the rule \"{}\" has no path",
                    rule.name
                )));
            }
            let id = rule.id();
            if ids.contains(&id) {
                return Err(ConfigError::Invalid(t!(
                    "nome di regola duplicato: {}",
                    "duplicate rule name: {}",
                    rule.name
                )));
            }
            ids.push(id);
        }
        if let Some(p) = self.triggers.low_disk_free_percent
            && !(1..=90).contains(&p)
        {
            return Err(ConfigError::Invalid(
                pick(
                    "la soglia di spazio libero deve essere tra 1 e 90%",
                    "the free space threshold must be between 1 and 90%",
                )
                .into(),
            ));
        }
        if self.triggers.interval_hours == Some(0) {
            return Err(ConfigError::Invalid(
                pick(
                    "l'intervallo di pianificazione deve essere almeno 1 ora",
                    "the schedule interval must be at least 1 hour",
                )
                .into(),
            ));
        }
        Ok(())
    }

    /// Whether a built-in provider runs with this configuration.
    pub fn is_enabled(&self, provider: &ProviderDef) -> bool {
        if let Some(&on) = self.providers.get(&provider.id) {
            return on;
        }
        provider.min_level.is_some_and(|min| min <= self.level)
    }

    /// Every provider that will run: enabled built-ins, then enabled custom rules.
    pub fn active_providers(&self) -> Vec<ProviderDef> {
        let mut out: Vec<ProviderDef> = builtin_providers()
            .into_iter()
            .filter(|p| self.is_enabled(p))
            .collect();
        out.extend(
            self.custom_rules
                .iter()
                .filter(|r| r.enabled)
                .map(CustomRule::to_provider),
        );
        out
    }

    /// Providers for one run: the configured ones at `level` (or the
    /// configured level), or exactly the `only` ids, even if the level would
    /// leave them out.
    pub fn select_providers(
        &self,
        level: Option<Level>,
        only: &[String],
    ) -> Result<Vec<ProviderDef>, String> {
        if only.is_empty() {
            let mut config = self.clone();
            if let Some(level) = level {
                config.level = level;
            }
            return Ok(config.active_providers());
        }
        let all: Vec<ProviderDef> = builtin_providers()
            .into_iter()
            .chain(self.custom_rules.iter().map(CustomRule::to_provider))
            .collect();
        for id in only {
            if !all.iter().any(|p| &p.id == id) {
                return Err(t!("categoria sconosciuta: {id}", "unknown category: {id}"));
            }
        }
        Ok(all.into_iter().filter(|p| only.contains(&p.id)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(config: &Config) -> Vec<String> {
        config
            .active_providers()
            .into_iter()
            .map(|p| p.id)
            .collect()
    }

    #[test]
    fn levels_include_lower_levels() {
        let mut c = Config {
            level: Level::Light,
            ..Config::default()
        };
        let light = ids(&c);
        assert!(light.contains(&"user_temp".to_string()));
        assert!(!light.contains(&"browser_chromium".to_string()));
        c.level = Level::Deep;
        let deep = ids(&c);
        assert!(light.iter().all(|id| deep.contains(id)));
        assert!(deep.contains(&"wu_download".to_string()));
        assert!(
            !deep.contains(&"prefetch".to_string()),
            "prefetch is manual only"
        );
    }

    #[test]
    fn overrides_win_over_level() {
        let mut c = Config {
            level: Level::Light,
            ..Config::default()
        };
        c.providers.insert("prefetch".into(), true);
        c.providers.insert("user_temp".into(), false);
        let active = ids(&c);
        assert!(active.contains(&"prefetch".to_string()));
        assert!(!active.contains(&"user_temp".to_string()));
    }

    #[test]
    fn toml_round_trip_with_custom_rule() {
        let text = r#"
level = "deep"
schedule_locked_on_reboot = true

[providers]
recycle_bin = false

[triggers]
on_boot = true
on_logon = true
low_disk_free_percent = 10

[[custom_rule]]
name = "Download vecchi"
path = '%USERPROFILE%\Downloads'
include = ["*.zip", "*.msi"]
min_age_days = 60
action = "recycle_bin"
"#;
        let c = Config::from_toml(text).unwrap();
        assert_eq!(c.level, Level::Deep);
        let rule = &c.custom_rules[0];
        assert_eq!(rule.id(), "custom:download_vecchi");
        let p = rule.to_provider();
        assert_eq!(p.scope, Scope::PerUser);
        assert_eq!(p.filter.min_age_hours, 60 * 24);
        assert_eq!(Config::from_toml(&c.to_toml()).unwrap(), c);
    }

    #[test]
    fn custom_ids_are_lower_case_in_any_alphabet() {
        let id = |name: &str| {
            CustomRule {
                name: name.into(),
                ..CustomRule::default()
            }
            .id()
        };
        assert_eq!(id("Old downloads"), "custom:old_downloads");
        assert_eq!(id("\u{c0}rea"), "custom:\u{e0}rea");
        assert_eq!(id("\u{130}NDEX"), "custom:index");
    }

    #[test]
    fn config_errors_state_their_cause_once() {
        use std::error::Error;
        let e = Config::from_toml("level = \"max\"").unwrap_err();
        // The cause is in the message; a source would print it twice.
        assert!(e.to_string().contains("max"), "{e}");
        assert!(e.source().is_none());
    }

    #[test]
    fn allow_users_only_for_fixed_paths() {
        let text = r#"
[[custom_rule]]
name = "Log app"
path = 'C:\AppLogs'
allow_users = true

[[custom_rule]]
name = "Cache condivisa"
path = 'C:\Shared\Cache'

[[custom_rule]]
name = "Miei download"
path = '%USERPROFILE%\Downloads'
allow_users = true
"#;
        let c = Config::from_toml(text).unwrap();
        let p: Vec<ProviderDef> = c.custom_rules.iter().map(CustomRule::to_provider).collect();
        assert_eq!(p[0].scope, Scope::System);
        assert!(p[0].allow_users && p[0].standard_user_may_clean());
        assert!(
            !p[1].allow_users && !p[1].standard_user_may_clean(),
            "default is admin only"
        );
        assert_eq!(p[2].scope, Scope::PerUser);
        assert!(!p[2].allow_users && p[2].standard_user_may_clean());
        assert!(
            builtin_providers()
                .iter()
                .filter(|b| b.scope == Scope::System)
                .all(|b| !b.standard_user_may_clean())
        );
        assert_eq!(Config::from_toml(&c.to_toml()).unwrap(), c);
    }

    #[test]
    fn unknown_categories_are_dropped_not_fatal() {
        let text = "level = \"deep\"\n[providers]\nnot_a_provider = true\nprefetch = true\n\
                    [triggers]\non_logon = true\n";
        let c = Config::from_toml(text).unwrap();
        assert_eq!(c.level, Level::Deep, "the rest of the file is kept");
        assert!(c.triggers.on_logon);
        assert_eq!(c.providers.len(), 1);
        assert_eq!(c.providers.get("prefetch"), Some(&true));
        assert_eq!(Config::unknown_providers(text), ["not_a_provider"]);
        assert!(Config::unknown_providers("level = \"light\"").is_empty());
        let mut written = c.clone();
        written.providers.insert("not_a_provider".into(), true);
        assert!(written.validate().is_err(), "never written back");
    }

    #[test]
    fn rejects_bad_configs() {
        assert!(Config::from_toml("unknown_key = 1").is_err());
        assert!(
            Config::from_toml("[[custom_rule]]\nname = \"x\"").is_err(),
            "missing path"
        );
        let dup =
            "[[custom_rule]]\nname='a'\npath='C:\\x'\n[[custom_rule]]\nname='A'\npath='C:\\y'";
        assert!(Config::from_toml(dup).is_err());
        assert!(Config::from_toml("[triggers]\nlow_disk_free_percent = 0").is_err());
    }

    #[test]
    fn missing_level_uses_install_default() {
        let text = "[triggers]\non_boot = true\non_logon = true\n";
        let c = Config::from_toml_with_default_level(text, Level::Light).unwrap();
        assert_eq!(c.level, Level::Light);
        assert!(c.triggers.on_logon);
        let c = Config::from_toml_with_default_level("level = \"deep\"", Level::Light).unwrap();
        assert_eq!(c.level, Level::Deep, "an explicit level wins");
    }

    #[test]
    fn select_by_level_or_ids() {
        let c = Config::default();
        let deep = c.select_providers(Some(Level::Deep), &[]).unwrap();
        assert!(deep.iter().any(|p| p.id == "wu_download"));
        let only = c.select_providers(None, &["prefetch".into()]).unwrap();
        assert_eq!(only.len(), 1);
        assert!(c.select_providers(None, &["nope".into()]).is_err());
    }

    #[test]
    fn default_config_serializes() {
        let c = Config::default();
        assert_eq!(Config::from_toml(&c.to_toml()).unwrap(), c);
    }
}
