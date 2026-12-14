use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

/// Cleaning intensity. Each built-in provider declares the lowest level that
/// enables it; higher levels include everything of the lower ones.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Temp folders and thumbnail cache: always safe.
    Light,
    /// Adds browser/system caches, error reports and old logs.
    #[default]
    Standard,
    /// Adds Windows Update download cache, crash dumps and recycle bin.
    Deep,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Light, Level::Standard, Level::Deep];

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Light => "light",
            Level::Standard => "standard",
            Level::Deep => "deep",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Level {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "light" | "leggero" => Ok(Level::Light),
            "standard" => Ok(Level::Standard),
            "deep" | "profondo" => Ok(Level::Deep),
            other => Err(onlyclean_i18n::t!(
                "livello sconosciuto: {other} (usa light, standard o deep)",
                "unknown level: {other} (use light, standard or deep)"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_ordered() {
        assert!(Level::Light < Level::Standard && Level::Standard < Level::Deep);
    }

    #[test]
    fn parses_italian_and_english_names() {
        assert_eq!("Profondo".parse::<Level>().unwrap(), Level::Deep);
        assert_eq!("light".parse::<Level>().unwrap(), Level::Light);
        assert!("max".parse::<Level>().is_err());
    }
}
