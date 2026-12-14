//! Italian `--help`. The texts in the clap definitions (doc comments) are
//! the English ones; when the language is Italian the built command tree is
//! walked once and every about, argument help, heading and usage line is
//! replaced. Clap's own words that are not reachable this way ("Usage:" in
//! error messages, the error messages themselves) stay in English.

use clap::{Arg, Command};
use std::path::Path;

/// Same layout as clap's default template, with the usage heading in Italian.
const TEMPLATE: &str = "{before-help}{about-with-newline}\nUso: {usage}\n\n{all-args}{after-help}";

/// Translates the help of `cmd` (the root command, not built yet).
pub fn localize(mut cmd: Command) -> Command {
    // The bin name clap would take from argv[0], set before building so the
    // usage lines rendered below carry it ("onlyclean.exe scan [OPZIONI]").
    if let Some(bin) = std::env::args_os().next().and_then(|a| {
        Path::new(&a)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }) {
        cmd = cmd.bin_name(bin);
    }
    cmd.build();
    walk(cmd, "")
}

fn walk(mut cmd: Command, path: &str) -> Command {
    let usage = cmd.render_usage().to_string();
    let usage = usage
        .strip_prefix("Usage: ")
        .unwrap_or(&usage)
        .replace("[OPTIONS]", "[OPZIONI]")
        .replace("<COMMAND>", "<COMANDO>")
        .replace("[COMMAND]", "[COMANDO]");
    cmd = cmd
        .override_usage(usage)
        .help_template(TEMPLATE)
        .subcommand_help_heading("Comandi");
    if let Some(text) = about(path) {
        cmd = cmd.about(text);
    }
    cmd = cmd.mut_args(arg);
    cmd.mut_subcommands(|sub| {
        let sub_path = if path.is_empty() {
            sub.get_name().to_string()
        } else {
            format!("{path} {}", sub.get_name())
        };
        walk(sub, &sub_path)
    })
}

/// About of a (sub)command by its path, e.g. "service scan". The `help`
/// subcommand repeats the tree under itself ("help service scan",
/// "config help path"), so the "help" segment is skipped.
fn about(path: &str) -> Option<&'static str> {
    if path == "help" || path.ends_with(" help") {
        return Some("Mostra questo messaggio o l'aiuto dei sottocomandi indicati");
    }
    let path = path
        .split(' ')
        .filter(|s| *s != "help")
        .collect::<Vec<_>>()
        .join(" ");
    Some(match path.as_str() {
        "scan" => "Analizza cosa verrebbe pulito, senza eliminare nulla",
        "clean" => "Pulisce. Chiede conferma se non c'è --yes",
        "providers" => "Elenca le categorie e se sono attive",
        "config" => "Comandi del file di configurazione",
        "config path" => "Mostra il percorso del file di configurazione",
        "config show" => "Mostra la configurazione effettiva",
        "config init" => "Scrive un file di configurazione predefinito, se non esiste",
        "config check" => "Controlla un file di configurazione senza applicarlo",
        "service" => "Comunica con il servizio OnlyClean in esecuzione",
        "service status" => "Stato del servizio, ultima esecuzione e i tuoi permessi",
        "service history" => "Esecuzioni recenti",
        "service scan" => "Anteprima tramite il servizio (il tuo profilo, o --all-users)",
        "service clean" => "Pulizia tramite il servizio (il tuo profilo, o --all-users)",
        "service apply" => "Invia il file di configurazione al servizio (amministratore)",
        "service pause" => "Sospende le esecuzioni automatiche (amministratore)",
        "service resume" => "Riprende le esecuzioni automatiche (amministratore)",
        "registry" => "Pulizia prudente del registro, solo a richiesta",
        "registry scan" => "Elenca cosa si potrebbe rimuovere, numerato, senza cambiare nulla",
        "registry clean" => {
            "Salva un backup, poi rimuove le voci scelte. Chiede conferma se non c'è --yes"
        }
        "registry backups" => "Backup che si possono ripristinare",
        "registry restore" => "Ripristina un backup per nome del file (da `registry backups`)",
        _ => return None,
    })
}

/// Help of an argument by id. Only arguments that have a help in English
/// get one, so the two languages list the same things.
fn arg_help(id: &str) -> Option<&'static str> {
    Some(match id {
        "config" => r"File di configurazione (predefinito: %ProgramData%\OnlyClean\config.toml)",
        "level" => "Livello al posto di quello configurato",
        "users" => "Di chi pulire i profili",
        "only" => "Solo queste categorie (id da `onlyclean providers`), separate da virgola",
        "json" => "Stampa il risultato in JSON",
        "verbose" => "Mostra cartelle, file più grandi ed errori per categoria",
        "yes" => "Non chiedere conferma",
        "all_users" => "Tutti i profili utente e le categorie di sistema (amministratore)",
        "pick" => "Numeri mostrati da `registry scan`, separati da virgola",
        "id" => "Id delle voci (come in `registry scan --json`)",
        "category" => "Categorie intere: uninstall, app_paths, shared_dlls, file_assoc, mru",
        "all" => "Tutto ciò che propone l'analisi",
        _ => return None,
    })
}

/// Help of a possible value of an argument.
fn value_help(id: &str, value: &str) -> Option<&'static str> {
    Some(match (id, value) {
        ("users", "current") => "Solo l'account che esegue il comando",
        ("users", "all") => "Tutti i profili utente del computer (amministratore)",
        ("users", "none") => "Solo le categorie di sistema",
        ("hive", "user") => "Le tue chiavi utente (HKCU)",
        ("hive", "machine") => "Chiavi del computer (HKLM): la pulizia richiede un amministratore",
        _ => return None,
    })
}

fn arg(a: Arg) -> Arg {
    let id = a.get_id().as_str().to_string();
    let english = a.get_help().map(|h| h.to_string());
    let mut a = if a.is_positional() {
        a.help_heading("Argomenti")
    } else {
        a.help_heading("Opzioni")
    };
    match id.as_str() {
        "help" => {
            // Clap adds a long form when some argument has a long help.
            a = a.help("Mostra l'aiuto");
            if a.get_long_help().is_some() {
                a = a.long_help("Mostra l'aiuto (riassunto con '-h')");
            }
            return a;
        }
        "version" => return a.help("Mostra la versione"),
        _ => {}
    }
    let mut short = if english.is_some() {
        arg_help(&id).unwrap_or_default().to_string()
    } else {
        String::new()
    };
    let mut long = short.clone();
    let takes_values = a.get_action().takes_values();

    // Possible values and defaults are clap's own words: hide them and
    // write them here, in the same layout.
    let values = a.get_possible_values();
    if takes_values && !values.is_empty() && !a.is_hide_possible_values_set() {
        let names: Vec<&str> = values.iter().map(|v| v.get_name()).collect();
        let width = names.iter().map(|n| n.len()).max().unwrap_or(0) + 1;
        let any_help = values.iter().any(|v| v.get_help().is_some());
        let list: Vec<String> = names
            .iter()
            .map(|n| match value_help(&id, n) {
                Some(h) => format!("- {:<width$} {h}", format!("{n}:")),
                None => format!("- {n}"),
            })
            .collect();
        join(
            &mut short,
            &format!("[valori possibili: {}]", names.join(", ")),
            " ",
        );
        if any_help {
            join(
                &mut long,
                &format!("Valori possibili:\n{}", list.join("\n")),
                "\n\n",
            );
        } else {
            join(
                &mut long,
                &format!("[valori possibili: {}]", names.join(", ")),
                " ",
            );
        }
        a = a.hide_possible_values(true);
    }
    let defaults: Vec<String> = a
        .get_default_values()
        .iter()
        .map(|v| v.to_string_lossy().into_owned())
        .collect();
    if takes_values && !defaults.is_empty() && !a.is_hide_default_value_set() {
        let text = format!("[predefinito: {}]", defaults.join(", "));
        join(&mut short, &text, " ");
        let sep = if long.contains('\n') { "\n\n" } else { " " };
        join(&mut long, &text, sep);
        a = a.hide_default_value(true);
    }
    if short.is_empty() {
        return a;
    }
    a = a.help(short.clone());
    if long != short {
        a = a.long_help(long);
    }
    a
}

fn join(text: &mut String, more: &str, sep: &str) {
    if !text.is_empty() {
        text.push_str(sep);
    }
    text.push_str(more);
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn help_of(path: &[&str]) -> String {
        let mut cmd = localize(crate::Cli::command());
        let mut sub = &mut cmd;
        for p in path {
            sub = sub.find_subcommand_mut(p).expect("subcommand");
        }
        sub.render_long_help().to_string()
    }

    #[test]
    fn root_help_is_italian() {
        let h = help_of(&[]);
        assert!(h.contains("Uso: "), "{h}");
        assert!(h.contains("Comandi:"), "{h}");
        assert!(h.contains("Opzioni:"), "{h}");
        assert!(h.contains("Mostra la versione"), "{h}");
        assert!(!h.contains("Options:"), "{h}");
        assert!(!h.contains("[OPTIONS]"), "{h}");
    }

    #[test]
    fn scan_lists_values_and_default_in_italian() {
        let h = help_of(&["scan"]);
        assert!(h.contains("Valori possibili:"), "{h}");
        assert!(h.contains("Solo l'account che esegue il comando"), "{h}");
        assert!(h.contains("[predefinito: current]"), "{h}");
        assert!(!h.contains("Possible values"), "{h}");
        assert!(!h.contains("[default:"), "{h}");
    }

    #[test]
    fn positional_arguments_have_an_italian_heading() {
        let h = help_of(&["config", "check"]);
        assert!(h.contains("Argomenti:"), "{h}");
        assert!(!h.contains("Arguments:"), "{h}");
    }

    #[test]
    fn every_english_text_has_an_italian_one() {
        fn check(cmd: &Command, path: &str) {
            if cmd.get_about().is_some() && !path.is_empty() {
                assert!(about(path).is_some(), "about of '{path}'");
            }
            for a in cmd.get_arguments() {
                let id = a.get_id().as_str();
                if a.get_help().is_some() && id != "help" && id != "version" {
                    assert!(arg_help(id).is_some(), "help of --{id} in '{path}'");
                }
            }
            for sub in cmd.get_subcommands() {
                let p = if path.is_empty() {
                    sub.get_name().to_string()
                } else {
                    format!("{path} {}", sub.get_name())
                };
                check(sub, &p);
            }
        }
        let mut cmd = crate::Cli::command();
        cmd.build();
        check(&cmd, "");
    }
}
