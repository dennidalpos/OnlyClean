//! Italian parsing errors. Clap writes its errors in English; when the
//! language is Italian the common kinds (unknown argument, missing or
//! invalid value, unknown or missing subcommand, missing required
//! argument, conflicts) are rebuilt here from the error's context, in the
//! same layout. Other kinds keep clap's English message.

use clap::error::{ContextKind, ContextValue, Error, ErrorKind};
use std::error::Error as _;
use std::fmt::Write as _;

const TAB: &str = "  ";

/// The Italian text of `err`, or `None` when it is not one of the kinds
/// translated here (help and version output included).
pub fn render(err: &Error) -> Option<String> {
    let mut out = String::from("errore: ");
    out.push_str(&message(err)?);

    let mut suggested = false;
    for (kind, what) in [
        (ContextKind::SuggestedSubcommand, Similar::Subcommand),
        (ContextKind::SuggestedArg, Similar::Argument),
        (ContextKind::SuggestedValue, Similar::Value),
    ] {
        if let Some(value) = err.get(kind) {
            out.push('\n');
            if !suggested {
                out.push('\n');
                suggested = true;
            }
            did_you_mean(&mut out, what, value);
        }
    }
    if let Some(ContextValue::StyledStrs(tips)) = err.get(ContextKind::Suggested) {
        if !suggested {
            out.push('\n');
        }
        for tip in tips {
            let _ = write!(out, "\n{TAB}suggerimento: {}", tip_it(&tip.to_string()));
        }
    }
    if let Some(ContextValue::StyledStr(usage)) = err.get(ContextKind::Usage) {
        let usage = usage.to_string();
        let usage = usage
            .strip_prefix("Usage:")
            .map_or(usage.clone(), |rest| format!("Uso:{rest}"));
        let _ = write!(out, "\n\n{usage}");
    }
    out.push_str("\n\nPer altre informazioni, prova '--help'.\n");
    Some(out)
}

fn string(err: &Error, kind: ContextKind) -> Option<&str> {
    match err.get(kind) {
        Some(ContextValue::String(s)) => Some(s),
        _ => None,
    }
}

fn message(err: &Error) -> Option<String> {
    let arg = || string(err, ContextKind::InvalidArg);
    let value = || string(err, ContextKind::InvalidValue);
    let mut m = String::new();
    match err.kind() {
        ErrorKind::UnknownArgument => {
            let _ = write!(m, "argomento inatteso '{}'", arg()?);
        }
        ErrorKind::InvalidValue => {
            let (arg, value) = (arg()?, value()?);
            if value.is_empty() {
                let _ = write!(m, "manca il valore di '{arg}'");
            } else {
                let _ = write!(m, "valore non valido '{value}' per '{arg}'");
            }
            values_list(&mut m, "valori possibili", err.get(ContextKind::ValidValue));
        }
        ErrorKind::ValueValidation => {
            let _ = write!(m, "valore non valido '{}' per '{}'", value()?, arg()?);
            if let Some(source) = err.source() {
                let _ = write!(m, ": {source}");
            }
        }
        ErrorKind::InvalidSubcommand => {
            let _ = write!(
                m,
                "sottocomando sconosciuto '{}'",
                string(err, ContextKind::InvalidSubcommand)?
            );
        }
        ErrorKind::MissingSubcommand => {
            let _ = write!(
                m,
                "'{}' richiede un sottocomando",
                string(err, ContextKind::InvalidSubcommand)?
            );
            values_list(
                &mut m,
                "sottocomandi",
                err.get(ContextKind::ValidSubcommand),
            );
        }
        ErrorKind::MissingRequiredArgument => {
            let Some(ContextValue::Strings(args)) = err.get(ContextKind::InvalidArg) else {
                return None;
            };
            m.push_str("mancano questi argomenti obbligatori:");
            for a in args {
                let _ = write!(m, "\n{TAB}{a}");
            }
        }
        ErrorKind::TooManyValues => {
            let _ = write!(
                m,
                "valore inatteso '{}' per '{}': non ne servono altri",
                value()?,
                arg()?
            );
        }
        ErrorKind::ArgumentConflict => {
            let arg = arg()?;
            let prior = err.get(ContextKind::PriorArg);
            if prior == Some(&ContextValue::String(arg.to_string())) {
                let _ = write!(m, "l'argomento '{arg}' non si può usare più di una volta");
                return Some(m);
            }
            let _ = write!(m, "l'argomento '{arg}' non si può usare con");
            match prior {
                Some(ContextValue::Strings(values)) => {
                    m.push(':');
                    for v in values {
                        let _ = write!(m, "\n{TAB}{v}");
                    }
                }
                Some(ContextValue::String(v)) => {
                    let _ = write!(m, " '{v}'");
                }
                _ => m.push_str(" uno o più degli altri argomenti indicati"),
            }
        }
        _ => return None,
    }
    Some(m)
}

fn values_list(m: &mut String, name: &str, values: Option<&ContextValue>) {
    if let Some(ContextValue::Strings(values)) = values
        && !values.is_empty()
    {
        let _ = write!(m, "\n{TAB}[{name}: {}]", values.join(", "));
    }
}

#[derive(Clone, Copy)]
enum Similar {
    Subcommand,
    Argument,
    Value,
}

fn did_you_mean(out: &mut String, what: Similar, value: &ContextValue) {
    let (one, many) = match what {
        Similar::Subcommand => (
            "esiste un sottocomando simile",
            "esistono sottocomandi simili",
        ),
        Similar::Argument => ("esiste un argomento simile", "esistono argomenti simili"),
        Similar::Value => ("esiste un valore simile", "esistono valori simili"),
    };
    let list: Vec<String> = match value {
        ContextValue::String(s) => vec![format!("'{s}'")],
        ContextValue::Strings(v) => v.iter().map(|s| format!("'{s}'")).collect(),
        _ => return,
    };
    let lead = if list.len() == 1 { one } else { many };
    let _ = write!(out, "{TAB}suggerimento: {lead}: {}", list.join(", "));
}

/// Clap's free-form tips. The one it gives for an unknown `-x` argument is
/// translated; others are left as they are.
fn tip_it(tip: &str) -> String {
    if let Some(rest) = tip.strip_prefix("to pass '")
        && let Some((arg, tail)) = rest.split_once("' as a value, use '")
    {
        let usage = tail.strip_suffix('\'').unwrap_or(tail);
        return format!("per passare '{arg}' come valore, usa '{usage}'");
    }
    tip.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn error_for(args: &[&str]) -> Error {
        let cmd = crate::help_it::localize(crate::Cli::command());
        let argv = std::iter::once("onlyclean").chain(args.iter().copied());
        match cmd.try_get_matches_from(argv) {
            Ok(_) => panic!("{args:?} parsed"),
            Err(e) => e,
        }
    }

    fn italian(args: &[&str]) -> String {
        let e = error_for(args);
        render(&e).unwrap_or_else(|| panic!("{:?} not translated: {e}", e.kind()))
    }

    /// Clap prints the usage line only for some kinds (not for value errors).
    fn assert_italian_frame(text: &str) {
        assert!(text.starts_with("errore: "), "{text}");
        assert!(
            text.ends_with("Per altre informazioni, prova '--help'.\n"),
            "{text}"
        );
        for english in ["error:", "Usage:", "For more information", "tip:"] {
            assert!(!text.contains(english), "{english} in {text}");
        }
    }

    #[test]
    fn unknown_argument() {
        let t = italian(&["scan", "--nope"]);
        assert!(t.contains("argomento inatteso '--nope'"), "{t}");
        assert!(t.contains("\n\nUso: onlyclean"), "{t}");
        assert_italian_frame(&t);
    }

    #[test]
    fn unknown_argument_with_a_suggestion() {
        let t = italian(&["scan", "--jsn"]);
        assert!(
            t.contains("suggerimento: esiste un argomento simile: '--json'"),
            "{t}"
        );
        assert_italian_frame(&t);
    }

    #[test]
    fn missing_value() {
        let t = italian(&["scan", "--users"]);
        assert!(t.contains("manca il valore di '--users <USERS>'"), "{t}");
        assert!(t.contains("[valori possibili: current, all, none]"), "{t}");
        assert_italian_frame(&t);
    }

    #[test]
    fn invalid_value() {
        let t = italian(&["scan", "--users", "tutti"]);
        assert!(
            t.contains("valore non valido 'tutti' per '--users <USERS>'"),
            "{t}"
        );
        assert_italian_frame(&t);
    }

    #[test]
    fn invalid_level_keeps_the_level_message() {
        let e = onlyclean_i18n::with_lang(onlyclean_i18n::Lang::It, || {
            error_for(&["scan", "--level", "max"])
        });
        assert_eq!(e.kind(), ErrorKind::ValueValidation);
        let t = render(&e).expect("translated");
        assert!(
            t.contains("valore non valido 'max' per '--level <LEVEL>': livello sconosciuto: max"),
            "{t}"
        );
        assert_italian_frame(&t);
    }

    #[test]
    fn unknown_subcommand() {
        let t = italian(&["scna"]);
        assert!(t.contains("sottocomando sconosciuto 'scna'"), "{t}");
        assert!(t.contains("esiste un sottocomando simile: 'scan'"), "{t}");
        assert_italian_frame(&t);
    }

    #[test]
    fn missing_required_argument() {
        let t = italian(&["config", "check"]);
        assert!(
            t.contains("mancano questi argomenti obbligatori:\n  <FILE>"),
            "{t}"
        );
        assert_italian_frame(&t);
    }

    #[test]
    fn help_and_version_are_left_to_clap() {
        assert!(render(&error_for(&["--help"])).is_none());
        assert!(render(&error_for(&["--version"])).is_none());
    }

    #[test]
    fn dash_tip_is_translated() {
        assert_eq!(
            tip_it("to pass '-x' as a value, use '-- -x'"),
            "per passare '-x' come valore, usa '-- -x'"
        );
    }
}
