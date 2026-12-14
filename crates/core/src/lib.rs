//! OnlyClean core model: cleaning levels, provider definitions, user rules,
//! configuration and reports. This crate does no Windows I/O so that it can be
//! shared by the service, the tray UI and the CLI and tested anywhere.

pub mod config;
pub mod level;
pub mod provider;
pub mod registry;
pub mod report;

pub use config::{Config, ConfigError, CustomRule, Triggers};
pub use level::Level;
pub use provider::{
    Action, CATEGORY_TEXTS, CategoryText, Filter, Kind, ProviderDef, Scope, builtin_providers,
    category_name, category_text, is_per_user_template,
};
pub use registry::{Hive, RegBackup, RegCategory, RegCleanResult, RegEntry};
pub use report::{CategoryReport, Progress, Report};
