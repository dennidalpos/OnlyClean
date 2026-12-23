//! Language choice and translations for OnlyClean (Italian and English).
//!
//! The language comes, in order, from:
//! 1. the `ONLYCLEAN_LANG` environment variable (`it` or `en`), meant for
//!    tests and screenshots;
//! 2. the per-user override in `HKCU\Software\OnlyClean\Language`
//!    (`auto`, `it` or `en`);
//! 3. the Windows display language: `it-*` gives Italian, anything else
//!    gives English.
//!
//! The chosen language is kept in a process-wide setting ([`current`]).
//! Code-side strings are written with [`t!`], which holds both languages at
//! the call site, or looked up by key in a static [`Entry`] table with [`tr`].

mod msg;
pub use msg::Msg;

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};

/// Environment variable that forces the language (`it` or `en`).
pub const ENV_VAR: &str = "ONLYCLEAN_LANG";
/// Registry key, under HKCU (or a user's hive), of the per-user override.
pub const REG_KEY: &str = r"Software\OnlyClean";
/// Registry value of the per-user override: `auto`, `it` or `en`.
pub const REG_VALUE: &str = "Language";

/// A language of the user interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    It,
    En,
}

impl Lang {
    /// Short code: `it` or `en`.
    pub fn code(self) -> &'static str {
        match self {
            Lang::It => "it",
            Lang::En => "en",
        }
    }

    /// Language for a BCP 47 tag such as `it-IT` or `de-DE`: Italian for any
    /// `it` tag, English for everything else.
    pub fn from_tag(tag: &str) -> Lang {
        let primary = tag.trim().split(['-', '_']).next().unwrap_or("");
        if primary.eq_ignore_ascii_case("it") {
            Lang::It
        } else {
            Lang::En
        }
    }

    /// Language for a Windows LANGID: Italian when its primary language is
    /// LANG_ITALIAN (0x10).
    pub fn from_langid(langid: u16) -> Lang {
        if langid & 0x3ff == 0x10 {
            Lang::It
        } else {
            Lang::En
        }
    }
}

/// The per-user choice: follow Windows, or a fixed language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Pref {
    #[default]
    Auto,
    It,
    En,
}

impl Pref {
    /// All choices, in the order the tray shows them.
    pub const ALL: [Pref; 3] = [Pref::Auto, Pref::It, Pref::En];

    /// Reads a stored value; anything unknown means [`Pref::Auto`].
    pub fn parse(value: &str) -> Pref {
        match value.trim().to_ascii_lowercase().as_str() {
            "it" => Pref::It,
            "en" => Pref::En,
            _ => Pref::Auto,
        }
    }

    /// The value stored in the registry.
    pub fn as_str(self) -> &'static str {
        match self {
            Pref::Auto => "auto",
            Pref::It => "it",
            Pref::En => "en",
        }
    }

    /// The fixed language, if any.
    pub fn lang(self) -> Option<Lang> {
        match self {
            Pref::Auto => None,
            Pref::It => Some(Lang::It),
            Pref::En => Some(Lang::En),
        }
    }
}

/// Picks the language: the environment variable (if `it` or `en`), then the
/// override, then the Windows language.
pub fn resolve(env: Option<&str>, pref: Pref, windows: Lang) -> Lang {
    env.and_then(|v| Pref::parse(v).lang())
        .or(pref.lang())
        .unwrap_or(windows)
}

/// The value of [`ENV_VAR`], if set.
pub fn env_override() -> Option<String> {
    std::env::var(ENV_VAR).ok()
}

static CURRENT: AtomicU8 = AtomicU8::new(1);

thread_local! {
    /// Language of the request this thread is serving, if any.
    static LOCAL: Cell<Option<Lang>> = const { Cell::new(None) };
}

/// The language in use: the one set for this thread by [`with_lang`], else
/// the one of the process (English until set).
pub fn current() -> Lang {
    LOCAL.with(Cell::get).unwrap_or_else(|| {
        if CURRENT.load(Ordering::Relaxed) == 0 {
            Lang::It
        } else {
            Lang::En
        }
    })
}

/// Runs `f` with `lang` as the language of this thread, for example while
/// the service answers a client in that client's language.
pub fn with_lang<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Lang>);
    impl Drop for Restore {
        fn drop(&mut self) {
            LOCAL.with(|l| l.set(self.0));
        }
    }
    let _restore = Restore(LOCAL.with(|l| l.replace(Some(lang))));
    f()
}

/// Sets the language used by [`t!`], [`pick`] and [`tr`].
pub fn set_current(lang: Lang) {
    CURRENT.store(
        match lang {
            Lang::It => 0,
            Lang::En => 1,
        },
        Ordering::Relaxed,
    );
}

/// One of two static strings, in the current language.
pub fn pick(it: &'static str, en: &'static str) -> &'static str {
    match current() {
        Lang::It => it,
        Lang::En => en,
    }
}

/// The word that goes with the count `n`: `one` for exactly 1, else `many`.
/// The rule is the same in Italian ("1 voce", "2 voci") and in English.
pub fn plural<'a, N: PartialEq + From<u8>>(n: N, one: &'a str, many: &'a str) -> &'a str {
    if n == N::from(1) { one } else { many }
}

/// A translated string, by key.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub key: &'static str,
    pub it: &'static str,
    pub en: &'static str,
}

impl Entry {
    pub fn get(&self, lang: Lang) -> &'static str {
        match lang {
            Lang::It => self.it,
            Lang::En => self.en,
        }
    }
}

/// Looks `key` up in `table` in the given language. An empty translation
/// falls back to English; a missing key gives `None`.
pub fn lookup(table: &'static [Entry], key: &str, lang: Lang) -> Option<&'static str> {
    let e = table.iter().find(|e| e.key == key)?;
    let s = e.get(lang);
    Some(if s.is_empty() { e.en } else { s })
}

/// Looks `key` up in `table` in the current language; a missing key gives
/// the key itself, so a gap shows up instead of an empty label.
pub fn tr<'a>(table: &'static [Entry], key: &'a str) -> &'a str {
    lookup(table, key, current()).unwrap_or(key)
}

/// A `String` in the current language, from an Italian and an English
/// format string. Both can name variables of the caller, as in `format!`:
///
/// ```
/// let n = 3;
/// onlyclean_i18n::set_current(onlyclean_i18n::Lang::En);
/// assert_eq!(onlyclean_i18n::t!("{n} file", "{n} files"), "3 files");
/// ```
#[macro_export]
macro_rules! t {
    ($it:literal, $en:literal $(,)?) => {
        match $crate::current() {
            $crate::Lang::It => ::std::format!($it),
            $crate::Lang::En => ::std::format!($en),
        }
    };
    ($it:literal, $en:literal, $($arg:tt)+) => {
        match $crate::current() {
            $crate::Lang::It => ::std::format!($it, $($arg)+),
            $crate::Lang::En => ::std::format!($en, $($arg)+),
        }
    };
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags() {
        assert_eq!(Lang::from_tag("it-IT"), Lang::It);
        assert_eq!(Lang::from_tag("it-CH"), Lang::It);
        assert_eq!(Lang::from_tag("it"), Lang::It);
        assert_eq!(Lang::from_tag("IT_it"), Lang::It);
        assert_eq!(Lang::from_tag("en-US"), Lang::En);
        assert_eq!(Lang::from_tag("de-DE"), Lang::En);
        assert_eq!(Lang::from_tag(""), Lang::En);
    }

    #[test]
    fn langids() {
        assert_eq!(Lang::from_langid(0x0410), Lang::It); // it-IT
        assert_eq!(Lang::from_langid(0x0810), Lang::It); // it-CH
        assert_eq!(Lang::from_langid(0x0409), Lang::En); // en-US
        assert_eq!(Lang::from_langid(0x0407), Lang::En); // de-DE
    }

    #[test]
    fn prefs() {
        assert_eq!(Pref::parse("it"), Pref::It);
        assert_eq!(Pref::parse(" EN "), Pref::En);
        assert_eq!(Pref::parse("auto"), Pref::Auto);
        assert_eq!(Pref::parse("fr"), Pref::Auto);
        assert_eq!(Pref::parse(""), Pref::Auto);
        for p in Pref::ALL {
            assert_eq!(Pref::parse(p.as_str()), p);
        }
    }

    #[test]
    fn resolution() {
        assert_eq!(resolve(None, Pref::Auto, Lang::It), Lang::It);
        assert_eq!(resolve(None, Pref::Auto, Lang::En), Lang::En);
        // The override wins over Windows.
        assert_eq!(resolve(None, Pref::En, Lang::It), Lang::En);
        assert_eq!(resolve(None, Pref::It, Lang::En), Lang::It);
        // The environment wins over both; an unknown value is ignored.
        assert_eq!(resolve(Some("it"), Pref::En, Lang::En), Lang::It);
        assert_eq!(resolve(Some("en"), Pref::It, Lang::It), Lang::En);
        assert_eq!(resolve(Some("xx"), Pref::It, Lang::En), Lang::It);
        // An unknown stored value means "follow Windows".
        assert_eq!(resolve(None, Pref::parse("fr"), Lang::It), Lang::It);
    }

    #[test]
    fn plurals() {
        assert_eq!(plural(0u64, "file", "files"), "files");
        assert_eq!(plural(1u64, "file", "files"), "file");
        assert_eq!(plural(2u64, "file", "files"), "files");
    }

    static TABLE: &[Entry] = &[
        Entry {
            key: "a",
            it: "uno",
            en: "one",
        },
        Entry {
            key: "b",
            it: "",
            en: "two",
        },
    ];

    #[test]
    fn tables_and_macro() {
        assert_eq!(lookup(TABLE, "a", Lang::It), Some("uno"));
        assert_eq!(lookup(TABLE, "a", Lang::En), Some("one"));
        assert_eq!(lookup(TABLE, "b", Lang::It), Some("two"));
        assert_eq!(lookup(TABLE, "c", Lang::It), None);

        let n = 2;
        set_current(Lang::It);
        assert_eq!(tr(TABLE, "a"), "uno");
        assert_eq!(tr(TABLE, "c"), "c");
        assert_eq!(pick("sì", "yes"), "sì");
        assert_eq!(t!("{n} file", "{n} files"), "2 file");
        assert_eq!(t!("{} di {}", "{} of {}", 1, n), "1 di 2");
        set_current(Lang::En);
        assert_eq!(t!("{n} file", "{n} files"), "2 files");
        assert_eq!(t!("{} di {}", "{} of {}", 1, n), "1 of 2");
        assert_eq!(pick("sì", "yes"), "yes");

        // A thread language wins over the process one, and only inside.
        let inner = with_lang(Lang::It, || {
            let nested = with_lang(Lang::En, || pick("sì", "yes"));
            (pick("sì", "yes"), nested)
        });
        assert_eq!(inner, ("sì", "yes"));
        assert_eq!(current(), Lang::En);
        let other = std::thread::spawn(|| with_lang(Lang::It, current)).join();
        assert_eq!(other.unwrap(), Lang::It);
    }
}
