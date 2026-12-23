//! A message kept in both languages.

use crate::{Lang, current, with_lang};
use std::fmt;

/// A message kept in both languages until it is shown: the same report is
/// logged in English by the service and sent to a client in the client's
/// language. It reads as text in the current language, and is stored and
/// sent as that text alone.
///
/// ```
/// use onlyclean_i18n::{Lang, Msg, t, with_lang};
/// let n = 3;
/// let m = Msg::new(|| t!("{n} cartelle", "{n} folders"));
/// assert_eq!(with_lang(Lang::It, || m.to_string()), "3 cartelle");
/// assert_eq!(with_lang(Lang::En, || m.to_string()), "3 folders");
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Msg {
    it: String,
    en: String,
}

impl Msg {
    /// `text` runs once per language: whatever it formats, another [`Msg`]
    /// or an error that holds one included, comes out in that language.
    pub fn new(text: impl Fn() -> String) -> Msg {
        Msg {
            it: with_lang(Lang::It, &text),
            en: with_lang(Lang::En, &text),
        }
    }
}

/// A text that is the same in both languages, or already translated.
impl From<String> for Msg {
    fn from(text: String) -> Msg {
        Msg {
            it: text.clone(),
            en: text,
        }
    }
}

impl std::ops::Deref for Msg {
    type Target = str;

    fn deref(&self) -> &str {
        match current() {
            Lang::It => &self.it,
            Lang::En => &self.en,
        }
    }
}

impl fmt::Display for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self)
    }
}

impl fmt::Debug for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// So that `io::Error::other` can carry one.
impl std::error::Error for Msg {}

impl serde::Serialize for Msg {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Msg {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Msg, D::Error> {
        <String as serde::Deserialize>::deserialize(deserializer).map(Msg::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::t;

    #[test]
    fn a_message_inside_an_error_follows_the_language() {
        let e = std::io::Error::other(Msg::new(|| t!("file aperto", "open file")));
        let path = r"C:\x";
        let m = Msg::new(|| t!("{path}: errore: {e}", "{path}: error: {e}"));
        with_lang(Lang::It, || {
            assert_eq!(m.to_string(), r"C:\x: errore: file aperto");
        });
        with_lang(Lang::En, || {
            assert_eq!(m.to_string(), r"C:\x: error: open file");
        });
    }
}
