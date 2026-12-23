//! `onlyclean` command line: preview and clean with the same engine the
//! service uses. Useful on Server Core, in scripts and for testing.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use onlyclean_core::report::{format_bytes, format_utc};
use onlyclean_core::{
    Config, Hive, Level, Progress, RegBackup, RegCategory, RegCleanResult, RegEntry, Report,
    builtin_providers,
};
use onlyclean_engine::{Options, Target, fsx};
use onlyclean_i18n::{pick, plural, t};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

mod errors_it;
mod help_it;

#[derive(Parser)]
#[command(
    name = "onlyclean",
    version,
    about = "Pulizia di file temporanei e cache di Windows"
)]
struct Cli {
    /// Configuration file (default: %ProgramData%\OnlyClean\config.toml).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum Users {
    /// Only the account running the command.
    Current,
    /// Every user profile of the machine (administrator).
    All,
    /// System categories only.
    None,
}

#[derive(clap::Args)]
struct RunArgs {
    /// Override the configured level.
    #[arg(long)]
    level: Option<Level>,
    /// Whose profiles to clean.
    #[arg(long, value_enum, default_value_t = Users::Current)]
    users: Users,
    /// Only these categories (ids from `onlyclean providers`), comma separated.
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
    /// Show folders, largest files and errors per category.
    #[arg(short, long)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Analyse what would be cleaned, without deleting anything.
    Scan(RunArgs),
    /// Clean. Asks for confirmation unless --yes is given.
    Clean {
        #[command(flatten)]
        args: RunArgs,
        /// Do not ask for confirmation.
        #[arg(short, long)]
        yes: bool,
    },
    /// List the categories and whether they are active.
    Providers {
        #[arg(long)]
        level: Option<Level>,
    },
    /// Configuration file commands.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Talk to the running OnlyClean service.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Conservative registry cleaning, only on request.
    Registry {
        #[command(subcommand)]
        action: RegistryAction,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Hives {
    /// Your user keys (HKCU).
    User,
    /// Machine keys (HKLM): cleaning needs an administrator.
    Machine,
    All,
}

#[derive(Subcommand)]
enum RegistryAction {
    /// List what could be removed, numbered, without changing anything.
    Scan {
        #[arg(long, value_enum, default_value_t = Hives::All)]
        hive: Hives,
        #[arg(long)]
        json: bool,
    },
    /// Back up, then remove the chosen entries. Asks for confirmation unless --yes.
    Clean {
        #[arg(long, value_enum, default_value_t = Hives::All)]
        hive: Hives,
        /// Numbers shown by `registry scan`, comma separated.
        #[arg(long, value_delimiter = ',')]
        pick: Vec<usize>,
        /// Entry ids (as in `registry scan --json`).
        #[arg(long)]
        id: Vec<String>,
        /// Whole categories: uninstall, app_paths, shared_dlls, file_assoc, mru, user_path.
        #[arg(long, value_delimiter = ',')]
        category: Vec<String>,
        /// Everything the scan proposes.
        #[arg(long)]
        all: bool,
        #[arg(short, long)]
        yes: bool,
    },
    /// Backups that can be restored.
    Backups,
    /// Restore a backup by file name (from `registry backups`).
    Restore { name: String },
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Service state, last run and your permissions.
    Status,
    /// Recent runs.
    History {
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Preview through the service (your profile, or --all-users).
    Scan(ServiceRunArgs),
    /// Clean through the service (your profile, or --all-users).
    Clean(ServiceRunArgs),
    /// Send the configuration file to the service (administrator).
    Apply { file: PathBuf },
    /// Suspend automatic runs (administrator).
    Pause {
        #[arg(long, default_value_t = 24)]
        hours: u32,
    },
    /// Resume automatic runs (administrator).
    Resume,
}

#[derive(clap::Args)]
struct ServiceRunArgs {
    #[arg(long)]
    level: Option<Level>,
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// Every user profile and the system categories (administrator).
    #[arg(long)]
    all_users: bool,
    #[arg(long)]
    json: bool,
    #[arg(short, long)]
    verbose: bool,
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the path of the configuration file.
    Path,
    /// Print the effective configuration.
    Show,
    /// Write a default configuration file if none exists.
    Init,
    /// Check a configuration file without applying it.
    Check { file: PathBuf },
}

fn default_config_path() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| r"C:\ProgramData".into());
    base.join("OnlyClean").join("config.toml")
}

/// Refuses a default config.toml owned by someone other than SYSTEM,
/// Administrators, TrustedInstaller or the account running the command.
/// Without the service, any user may create `C:\ProgramData\OnlyClean` and
/// put a config there whose custom folders an administrator would then clean.
fn check_config_owner(path: &std::path::Path) -> Result<()> {
    let owner = match fsx::owner_sid(path) {
        Ok(owner) => owner,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(e).with_context(|| {
                t!(
                    "proprietario di {} non verificabile",
                    "cannot verify the owner of {}",
                    path.display()
                )
            });
        }
    };
    let own = onlyclean_engine::impersonate::process_user_sid();
    if fsx::is_trusted_sid(&owner) || own.as_deref() == Some(owner.as_str()) {
        return Ok(());
    }
    bail!(t!(
        "{} appartiene a {owner}, non a un amministratore né a te: non viene usato. \
         Eliminalo o indica un altro file con --config.",
        "{} belongs to {owner}, not to an administrator or to you: not used. \
         Delete it or give another file with --config.",
        path.display()
    ))
}

fn main() -> ExitCode {
    onlyclean_i18n::init_user();
    match real_main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{}: {e:#}", pick("errore", "error"));
            ExitCode::from(2)
        }
    }
}

/// Prints a parsing error and exits with clap's code: in Italian for the
/// kinds `errors_it` knows, otherwise clap's own output (help and version
/// included).
fn parse_error(e: clap::Error, italian: bool) -> ! {
    if italian && let Some(text) = errors_it::render(&e) {
        eprint!("{text}");
        std::process::exit(e.exit_code());
    }
    e.exit()
}

/// "Yes" to a [s/N] or [y/N] question, in either language.
fn is_yes(answer: &str) -> bool {
    matches!(
        answer.trim().to_lowercase().as_str(),
        "s" | "si" | "sì" | "y" | "yes"
    )
}

fn real_main() -> Result<ExitCode> {
    use clap::{CommandFactory, FromArgMatches};
    let about = pick(
        "Pulizia di file temporanei e cache di Windows",
        "Cleans Windows temporary files and caches",
    );
    let italian = onlyclean_i18n::current() == onlyclean_i18n::Lang::It;
    let mut command = Cli::command().about(about);
    if italian {
        command = help_it::localize(command);
    }
    let cli = command
        .try_get_matches()
        .and_then(|m| Cli::from_arg_matches(&m))
        .unwrap_or_else(|e| parse_error(e, italian));
    let config_path = cli.config.clone().unwrap_or_else(default_config_path);
    let load = || {
        // A path given with --config is the caller's choice; the default one
        // must not be someone else's file (see `check_config_owner`).
        if cli.config.is_none() {
            check_config_owner(&config_path)?;
        }
        onlyclean_engine::load_config(&config_path)
            .with_context(|| format!("config {}", config_path.display()))
    };

    match cli.command {
        Command::Scan(args) => run(&load()?, &args, true),
        Command::Clean { args, yes } => {
            let config = load()?;
            if !yes {
                let preview = execute(&config, &args, true)?;
                if args.json {
                    if preview.total_files() == 0 {
                        println!("{}", serde_json::to_string_pretty(&preview)?);
                        return Ok(ExitCode::SUCCESS);
                    }
                    eprint!("{}", clean_prompt(preview.total_files()));
                } else {
                    print_report(&preview, args.verbose);
                }
                if preview.total_files() == 0 {
                    return Ok(ExitCode::SUCCESS);
                }
                if !args.json {
                    print!("{}", clean_prompt(preview.total_files()));
                }
                if args.json {
                    std::io::stderr().flush()?;
                } else {
                    std::io::stdout().flush()?;
                }
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !is_yes(&answer) {
                    if args.json {
                        println!("{}", serde_json::to_string_pretty(&preview)?);
                    } else {
                        println!("{}", pick("Annullato.", "Cancelled."));
                    }
                    return Ok(ExitCode::SUCCESS);
                }
            }
            run(&config, &args, false)
        }
        Command::Providers { level } => {
            let mut config = load()?;
            if let Some(level) = level {
                config.level = level;
            }
            println!("{}", t!("Livello: {}\n", "Level: {}\n", config.level));
            for p in builtin_providers() {
                let on = if config.is_enabled(&p) { "[x]" } else { "[ ]" };
                let min = p
                    .min_level
                    .map_or(pick("manuale", "by hand").to_string(), |l| l.to_string());
                let level = pick("livello", "level");
                println!("{on} {:<24} {:<34} {level}: {min}", p.id, p.name);
            }
            for r in &config.custom_rules {
                let on = if r.enabled { "[x]" } else { "[ ]" };
                println!("{on} {:<24} {:<34} {}", r.id(), r.name, r.path);
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Service { action } => service(action),
        Command::Registry { action } => registry(action),
        Command::Config { action } => {
            match action {
                ConfigAction::Path => println!("{}", config_path.display()),
                ConfigAction::Show => print!("{}", load()?.to_toml()),
                ConfigAction::Init => {
                    if config_path.exists() {
                        bail!(t!(
                            "{} esiste già",
                            "{} already exists",
                            config_path.display()
                        ));
                    }
                    onlyclean_engine::machine_defaults().save(&config_path)?;
                    println!("{}", t!("Creato {}", "Created {}", config_path.display()));
                }
                ConfigAction::Check { file } => {
                    let text = std::fs::read_to_string(&file)
                        .with_context(|| file.display().to_string())?;
                    Config::from_toml(&text)?;
                    println!("{}: {}", file.display(), pick("valida", "valid"));
                    let unknown = Config::unknown_providers(&text);
                    if !unknown.is_empty() {
                        println!(
                            "{}",
                            t!(
                                "attenzione: categorie sconosciute ignorate in [providers]: {}",
                                "warning: unknown categories ignored in [providers]: {}",
                                unknown.join(", ")
                            )
                        );
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn service(action: ServiceAction) -> Result<ExitCode> {
    use onlyclean_ipc::{Request, Response, RunRequest, call, call_with_progress};
    let (request, json, verbose) = match action {
        ServiceAction::Status => (Request::Status, false, false),
        ServiceAction::History { limit } => (Request::History { limit }, false, false),
        ServiceAction::Pause { hours } => (Request::Pause { hours }, false, false),
        ServiceAction::Resume => (Request::Resume, false, false),
        ServiceAction::Apply { file } => {
            let text =
                std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
            (
                Request::SetConfig {
                    config: Config::from_toml(&text)?,
                },
                false,
                false,
            )
        }
        ServiceAction::Scan(a) => {
            let r = RunRequest {
                level: a.level,
                only: a.only,
                all_users: a.all_users,
                progress: true,
            };
            (Request::Scan(r), a.json, a.verbose)
        }
        ServiceAction::Clean(a) => {
            let r = RunRequest {
                level: a.level,
                only: a.only,
                all_users: a.all_users,
                progress: true,
            };
            (Request::Clean(r), a.json, a.verbose)
        }
    };
    let run_kind = match &request {
        Request::Clean(_) => Some((pick("Pulizia in corso...", "Cleaning..."), false)),
        Request::Scan(_) => Some((pick("Analisi in corso...", "Scanning..."), true)),
        _ => None,
    };
    let response = match run_kind {
        Some((label, dry_run)) => {
            let spinner = (!json).then(|| Spinner::start(label));
            let update = spinner.as_ref().map(|s| s.updater(dry_run));
            ctrl::on_ctrl_c(|| {
                eprintln!(
                    "{}",
                    pick(
                        "\nAnnullamento richiesto: attendo il servizio (Ctrl+C di nuovo per uscire)...",
                        "\nCancel requested: waiting for the service (Ctrl+C again to quit)...",
                    )
                );
                if let Ok(Response::Denied { message } | Response::Error { message }) =
                    call(&Request::Cancel)
                {
                    eprintln!(
                        "{}",
                        t!(
                            "Annullamento non riuscito: {message}",
                            "Cancel failed: {message}"
                        )
                    );
                }
            });
            let response = call_with_progress(&request, |p| {
                if let Some(update) = &update {
                    update(p);
                }
            });
            ctrl::clear();
            drop(spinner);
            response
        }
        None => call(&request),
    };
    match response? {
        Response::Status(s) => {
            println!(
                "{}",
                t!(
                    "Servizio OnlyClean {} (protocollo {})",
                    "OnlyClean service {} (protocol {})",
                    s.version,
                    s.protocol
                )
            );
            println!(
                "{}{}",
                t!("Utente: {}", "User: {}", s.caller),
                if s.caller_is_admin {
                    pick(" (amministratore)", " (administrator)")
                } else {
                    ""
                }
            );
            println!(
                "{}",
                t!("Configurazione: {}", "Configuration: {}", s.config_path)
            );
            println!(
                "{}",
                t!(
                    "Pulizia in corso: {}",
                    "Clean running: {}",
                    if s.busy { pick("sì", "yes") } else { "no" }
                )
            );
            if let Some(until) = s.paused_until {
                println!(
                    "{}",
                    t!(
                        "Pulizie automatiche sospese fino a {} (UTC)",
                        "Automatic cleans paused until {} (UTC)",
                        format_utc(until)
                    )
                );
            }
            match s.last_run {
                Some(r) => print_run(&r),
                None => println!(
                    "{}",
                    pick("Nessuna pulizia ancora eseguita.", "No clean has run yet.")
                ),
            }
        }
        Response::History { runs } => {
            if runs.is_empty() {
                println!(
                    "{}",
                    pick("Nessuna pulizia registrata.", "No clean recorded.")
                );
            }
            for r in &runs {
                print_run(r);
            }
        }
        Response::Report(report) => {
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_report(&report, verbose);
            }
            if report.cancelled {
                return Ok(ExitCode::from(1));
            }
        }
        Response::Progress(_)
        | Response::RegistryCleaned(_)
        | Response::RegistryBackups { .. }
        | Response::RegistryRestored { .. } => bail!(pick(
            "risposta inattesa dal servizio",
            "unexpected answer from the service"
        )),
        Response::Config { config } => print!("{}", config.to_toml()),
        Response::Ok => println!("{}", pick("Fatto.", "Done.")),
        Response::Busy => {
            eprintln!(
                "{}",
                pick(
                    "Il servizio sta già eseguendo una pulizia: riprova tra poco.",
                    "The service is already cleaning: try again shortly.",
                )
            );
            return Ok(ExitCode::from(1));
        }
        Response::Denied { message } => {
            eprintln!(
                "{}",
                t!("Non consentito: {message}", "Not allowed: {message}")
            );
            return Ok(ExitCode::from(1));
        }
        Response::Error { message } => bail!(message),
    }
    Ok(ExitCode::SUCCESS)
}

fn registry_scan(hive: Hives) -> Vec<RegEntry> {
    let mut entries = Vec::new();
    if matches!(hive, Hives::User | Hives::All) {
        entries.extend(onlyclean_registry::scan(Hive::Hkcu));
    }
    if matches!(hive, Hives::Machine | Hives::All) {
        entries.extend(onlyclean_registry::scan(Hive::Hklm));
    }
    entries
}

fn print_entries(entries: &[RegEntry]) {
    if entries.is_empty() {
        println!(
            "{}",
            pick(
                "Niente da proporre nel registro.",
                "Nothing to propose in the registry.",
            )
        );
        return;
    }
    for (i, e) in entries.iter().enumerate() {
        println!(
            "{:>3}. {} {:<26} {}\n       {}\n       {}",
            i + 1,
            e.hive.short(),
            e.category.label(),
            e.name,
            e.reason,
            e.id()
        );
    }
}

fn registry(action: RegistryAction) -> Result<ExitCode> {
    use onlyclean_ipc::{Request, Response, call};
    match action {
        RegistryAction::Scan { hive, json } => {
            let entries = registry_scan(hive);
            if json {
                let out: Vec<serde_json::Value> = entries
                    .iter()
                    .map(|e| serde_json::json!({ "id": e.id(), "entry": e }))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                print_entries(&entries);
                if entries.iter().any(RegEntry::needs_admin) {
                    println!(
                        "{}",
                        pick(
                            "\nLe voci HKLM si rimuovono solo da amministratore, tramite il servizio.",
                            "\nHKLM entries are removed only by an administrator, through the service.",
                        )
                    );
                }
            }
        }
        RegistryAction::Clean {
            hive,
            pick: picked,
            id,
            category,
            all,
            yes,
        } => {
            let entries = registry_scan(hive);
            let mut categories = Vec::new();
            for c in &category {
                categories.push(
                    RegCategory::from_id(c).with_context(|| {
                        t!("categoria sconosciuta: {c}", "unknown category: {c}")
                    })?,
                );
            }
            for n in &picked {
                if *n == 0 || *n > entries.len() {
                    bail!(t!(
                        "numero {n} fuori elenco (vedi `onlyclean registry scan`)",
                        "number {n} not in the list (see `onlyclean registry scan`)"
                    ));
                }
            }
            let chosen: Vec<&RegEntry> = entries
                .iter()
                .enumerate()
                .filter(|(i, e)| {
                    all || picked.contains(&(i + 1))
                        || id.contains(&e.id())
                        || categories.contains(&e.category)
                })
                .map(|(_, e)| e)
                .collect();
            if chosen.is_empty() {
                println!(
                    "{}",
                    pick(
                        "Nessuna voce scelta: usa --pick, --id, --category o --all (vedi `onlyclean registry scan`).",
                        "No entry chosen: use --pick, --id, --category or --all (see `onlyclean registry scan`).",
                    )
                );
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{}",
                pick(
                    "Verranno salvate in un backup e rimosse:\n",
                    "These will be backed up and removed:\n",
                )
            );
            print_entries(&chosen.iter().map(|e| (*e).clone()).collect::<Vec<_>>());
            if !yes {
                let noun = plural(chosen.len(), "entry", "entries");
                let voci = plural(chosen.len(), "voce", "voci");
                print!(
                    "{}",
                    t!(
                        "\nProcedere con {} {voci}? [s/N] ",
                        "\nGo ahead with {} {noun}? [y/N] ",
                        chosen.len()
                    )
                );
                std::io::stdout().flush()?;
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !is_yes(&answer) {
                    println!("{}", pick("Annullato.", "Cancelled."));
                    return Ok(ExitCode::SUCCESS);
                }
            }
            let ids = |hive: Hive| -> Vec<String> {
                chosen
                    .iter()
                    .filter(|e| e.hive == hive)
                    .map(|e| e.id())
                    .collect()
            };
            let mut failed = false;
            let user_ids = ids(Hive::Hkcu);
            if !user_ids.is_empty() {
                let dir = onlyclean_registry::user_backup_dir();
                let result =
                    onlyclean_registry::clean(Hive::Hkcu, &user_ids, &dir).context(pick(
                        "backup del registro non riuscito, nessuna modifica",
                        "registry backup failed, nothing changed",
                    ))?;
                failed |= print_reg_result("HKCU", &result, &dir.display().to_string());
            }
            let machine_ids = ids(Hive::Hklm);
            if !machine_ids.is_empty() {
                match call(&Request::RegistryClean {
                    ids: machine_ids,
                    categories: Vec::new(),
                })? {
                    Response::RegistryCleaned(result) => {
                        failed |=
                            print_reg_result("HKLM", &result, r"%ProgramData%\OnlyClean\backups");
                    }
                    Response::Denied { message } => {
                        eprintln!(
                            "{}",
                            t!("HKLM non pulito: {message}", "HKLM not cleaned: {message}")
                        );
                        failed = true;
                    }
                    Response::Error { message } => {
                        eprintln!(
                            "{}",
                            t!(
                                "HKLM non pulito: {}",
                                "HKLM not cleaned: {}",
                                service_hint(&message)
                            )
                        );
                        failed = true;
                    }
                    other => bail!(t!(
                        "risposta inattesa: {other:?}",
                        "unexpected answer: {other:?}"
                    )),
                }
            }
            if failed {
                return Ok(ExitCode::from(1));
            }
        }
        RegistryAction::Backups => {
            let dir = onlyclean_registry::user_backup_dir();
            println!(
                "{}",
                t!("Backup HKCU in {}:", "HKCU backups in {}:", dir.display())
            );
            print_backups(
                &onlyclean_registry::list_backups(&dir)
                    .into_iter()
                    .filter(|b| b.hive == Hive::Hkcu)
                    .collect::<Vec<_>>(),
            );
            println!(
                "{}",
                pick("\nBackup HKLM (servizio):", "\nHKLM backups (service):")
            );
            match call(&Request::RegistryBackups) {
                Ok(Response::RegistryBackups { backups }) => print_backups(&backups),
                Ok(Response::Denied { message } | Response::Error { message }) => {
                    println!("  {}", service_hint(&message));
                }
                Ok(other) => println!(
                    "  {}",
                    t!(
                        "risposta inattesa: {other:?}",
                        "unexpected answer: {other:?}"
                    )
                ),
                Err(e) => println!("  {e}"),
            }
        }
        RegistryAction::Restore { name } => {
            if name.starts_with("registro-hkcu-") && !name.contains(['\\', '/']) {
                let path = onlyclean_registry::user_backup_dir().join(&name);
                let restored = onlyclean_registry::restore(&path, Hive::Hkcu)
                    .with_context(|| path.display().to_string())?;
                let values = restored.values;
                let noun = plural(values, "value", "values");
                let valori = plural(values, "valore", "valori");
                println!(
                    "{}",
                    t!(
                        "Ripristinato {name}: {values} {valori}.",
                        "Restored {name}: {values} {noun}."
                    )
                );
                for note in restored.notes {
                    println!("{note}");
                }
            } else if name.starts_with("registro-hklm-") {
                match call(&Request::RegistryRestore { name: name.clone() })? {
                    Response::RegistryRestored { values } => {
                        let noun = plural(values, "value", "values");
                        let valori = plural(values, "valore", "valori");
                        println!(
                            "{}",
                            t!(
                                "Ripristinato {name}: {values} {valori}.",
                                "Restored {name}: {values} {noun}."
                            )
                        )
                    }
                    Response::Denied { message } => {
                        eprintln!(
                            "{}",
                            t!("Non consentito: {message}", "Not allowed: {message}")
                        );
                        return Ok(ExitCode::from(1));
                    }
                    Response::Error { message } => bail!(service_hint(&message)),
                    other => bail!(t!(
                        "risposta inattesa: {other:?}",
                        "unexpected answer: {other:?}"
                    )),
                }
            } else {
                bail!(t!(
                    "nome di backup non valido: {name} (vedi `onlyclean registry backups`)",
                    "invalid backup name: {name} (see `onlyclean registry backups`)"
                ));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The question before deleting the `files` of the preview.
fn clean_prompt(files: u64) -> String {
    let noun = plural(files, "file", "files");
    t!(
        "\nProcedere con la pulizia di {files} file? [s/N] ",
        "\nClean {files} {noun}? [y/N] "
    )
}

/// A protocol 1 service does not know the registry requests.
fn service_hint(message: &str) -> String {
    // Older services answer in Italian, newer ones in the caller's language.
    if message.starts_with("richiesta non valida") || message.starts_with("invalid request") {
        t!(
            "{message} (il servizio installato è precedente alla 0.2.0: aggiorna OnlyClean)",
            "{message} (the installed service is older than 0.2.0: update OnlyClean)"
        )
    } else {
        message.to_string()
    }
}

/// Prints a clean result; true if something failed.
fn print_reg_result(hive: &str, r: &RegCleanResult, dir: &str) -> bool {
    let noun = plural(r.removed.len(), "entry", "entries");
    let rimosse = plural(r.removed.len(), "voce rimossa", "voci rimosse");
    println!(
        "{}",
        t!(
            "\n{hive}: {} {rimosse}{}",
            "\n{hive}: {} {noun} removed{}",
            r.removed.len(),
            r.backup
                .as_ref()
                .map(|b| format!(", backup {dir}\\{b}"))
                .unwrap_or_default()
        )
    );
    for id in &r.skipped {
        println!(
            "  {}",
            t!(
                "non più proposta, lasciata: {id}",
                "no longer proposed, left alone: {id}"
            )
        );
    }
    for (id, e) in &r.failed {
        println!(
            "  {}",
            t!("NON rimossa: {id}: {e}", "NOT removed: {id}: {e}")
        );
    }
    !r.failed.is_empty()
}

fn print_backups(backups: &[RegBackup]) {
    if backups.is_empty() {
        println!("  {}", pick("nessuno", "none"));
    }
    for b in backups {
        let noun = plural(b.entries, "entry", "entries");
        let voci = plural(b.entries, "voce", "voci");
        println!(
            "  {}",
            t!(
                "{}  {}  {} {voci}",
                "{}  {}  {} {noun}",
                format_utc(b.created),
                b.name,
                b.entries
            )
        );
    }
}

fn print_run(r: &onlyclean_ipc::RunSummary) {
    let noun = plural(r.deleted_files, "file", "files");
    println!(
        "  {}",
        t!(
            "{}  {:<15} {:<22} liberati {:>10} ({} file){}{}",
            "{}  {:<15} {:<22} freed {:>10} ({} {noun}){}{}",
            format_utc(r.started),
            r.trigger.label(),
            r.scope_label(),
            format_bytes(r.deleted_bytes),
            r.deleted_files,
            if r.errors > 0 {
                let noun = plural(r.errors, "error", "errors");
                let errori = plural(r.errors, "errore", "errori");
                t!(", {} {errori}", ", {} {noun}", r.errors)
            } else {
                String::new()
            },
            if r.cancelled {
                pick(", annullata", ", cancelled")
            } else {
                ""
            }
        )
    );
}

fn execute(config: &Config, args: &RunArgs, dry_run: bool) -> Result<Report> {
    // --only also enables categories that the level would leave out.
    let providers = config
        .select_providers(args.level, &args.only)
        .map_err(|e| {
            anyhow::anyhow!(t!(
                "{e} (vedi `onlyclean providers`)",
                "{e} (see `onlyclean providers`)"
            ))
        })?;
    let target = match args.users {
        Users::Current => Target::CurrentUser,
        Users::All => Target::AllUsers,
        Users::None => Target::SystemOnly,
    };
    let spinner = (!args.json).then(|| {
        Spinner::start(if dry_run {
            pick("Analisi in corso...", "Scanning...")
        } else {
            pick("Pulizia in corso...", "Cleaning...")
        })
    });
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = Arc::clone(&cancel);
        ctrl::on_ctrl_c(move || {
            cancel.store(true, Ordering::SeqCst);
            eprintln!(
                "{}",
                pick(
                    "\nAnnullamento in corso (Ctrl+C di nuovo per uscire)...",
                    "\nCancelling (Ctrl+C again to quit)...",
                )
            );
        });
    }
    let options = Options {
        dry_run,
        target,
        schedule_locked_on_reboot: config.schedule_locked_on_reboot,
        cancel: vec![cancel],
        progress: spinner
            .as_ref()
            .map(|s| Arc::new(s.updater(dry_run)) as onlyclean_engine::ProgressFn),
        impersonate_users: false,
    };
    let report = onlyclean_engine::run(&providers, &options);
    ctrl::clear();
    drop(spinner);
    Ok(report)
}

fn run(config: &Config, args: &RunArgs, dry_run: bool) -> Result<ExitCode> {
    let report = execute(config, args, dry_run)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report, args.verbose);
    }
    let had_errors = report.cancelled || report.categories.iter().any(|c| c.error_count > 0);
    Ok(if had_errors {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn print_report(report: &Report, verbose: bool) {
    println!(
        "{}\n",
        if report.dry_run {
            pick(
                "Analisi (nessun file viene eliminato)",
                "Scan (no file is deleted)",
            )
        } else {
            pick("Pulizia", "Clean")
        }
    );
    for c in &report.categories {
        // Padded to the width of the plural, so the sizes stay aligned.
        let width = pick("file", "files").len();
        let files_word = pick("file", plural(c.files, "file", "files"));
        let mut line = format!(
            "  {:<34} {:>8} {files_word:<width$} {:>10}",
            onlyclean_core::category_name(&c.id, &c.name),
            c.files,
            format_bytes(c.bytes)
        );
        if !report.dry_run {
            line.push_str(&format!(
                "   {} {:>10}",
                pick("eliminati", "deleted"),
                format_bytes(c.deleted_bytes)
            ));
            if c.locked_files > 0 {
                line.push_str(&format!(
                    "   {} {}",
                    pick("in uso", "in use"),
                    c.locked_files
                ));
            }
        }
        if c.error_count > 0 {
            line.push_str(&format!(
                "   {} {}",
                pick("errori", "errors"),
                c.error_count
            ));
        }
        println!("{line}");
        if verbose {
            for r in &c.roots {
                println!("      {}: {r}", pick("cartella", "folder"));
            }
            for r in &c.refused {
                println!("      {}: {r}", pick("RIFIUTATA", "REFUSED"));
            }
            for (p, s) in c.largest.iter().take(5) {
                println!("      {:>10}  {p}", format_bytes(*s));
            }
            for e in &c.errors {
                println!("      {}: {e}", pick("errore", "error"));
            }
        } else if !c.refused.is_empty() {
            let noun = plural(c.refused.len(), "folder", "folders");
            let rifiutate = plural(c.refused.len(), "cartella rifiutata", "cartelle rifiutate");
            println!(
                "      {}",
                t!(
                    "{} {rifiutate} dalla protezione (usa -v)",
                    "{} {noun} refused by the guard (use -v)",
                    c.refused.len()
                )
            );
        }
    }
    let total_word = pick("file", plural(report.total_files(), "file", "files"));
    let width = pick("file", "files").len();
    println!(
        "\n  {:<34} {:>8} {total_word:<width$} {:>10}",
        pick("Totale", "Total"),
        report.total_files(),
        format_bytes(report.total_bytes())
    );
    if !report.dry_run {
        let noun = plural(report.deleted_files(), "file", "files");
        println!(
            "  {}",
            t!(
                "Liberati: {} ({} file)",
                "Freed: {} ({} {noun})",
                format_bytes(report.deleted_bytes()),
                report.deleted_files()
            )
        );
        let scheduled: u64 = report
            .categories
            .iter()
            .map(|c| c.scheduled_on_reboot)
            .sum();
        if scheduled > 0 {
            let noun = plural(scheduled, "file", "files");
            let verranno = plural(scheduled, "verrà eliminato", "verranno eliminati");
            println!(
                "  {}",
                t!(
                    "{scheduled} file in uso {verranno} al prossimo riavvio.",
                    "{scheduled} {noun} in use will be deleted at the next restart."
                )
            );
        }
    }
    for n in &report.notes {
        println!("\n{}: {n}", pick("Nota", "Note"));
    }
    // Measured after the run, so after a clean it shows the space gained.
    let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    if let Some((free, total)) = fsx::free_space(&PathBuf::from(format!("{system_drive}\\"))) {
        // %SystemDrive% already ends with ':' ("C:"), so no colon follows it.
        let after = if report.dry_run {
            ""
        } else {
            pick(" (dopo la pulizia)", " (after the clean)")
        };
        println!(
            "{}",
            t!(
                "\nSpazio libero sul disco {system_drive} {} di {}{after}",
                "\nFree space on drive {system_drive} {} of {}{after}",
                format_bytes(free),
                format_bytes(total)
            )
        );
    }
}

/// Width of the progress line on stderr.
const LINE: usize = 100;

/// While a scan or clean runs, shows "Cleaning... 12 s" and the
/// current category with the totals so far on stderr (only on a console, so
/// redirected or JSON output stays clean). The line is erased at the end.
struct Spinner {
    done: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Spinner {
    fn start(label: &'static str) -> Spinner {
        use std::io::IsTerminal;
        let done = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(String::new()));
        let thread = std::io::stderr().is_terminal().then(|| {
            let done = Arc::clone(&done);
            let status = Arc::clone(&status);
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                let frames = ['|', '/', '-', '\\'];
                let mut i = 0;
                let mut err = std::io::stderr();
                while !done.load(Ordering::SeqCst) {
                    let status = status.lock().map(|s| s.clone()).unwrap_or_default();
                    let line = format!(
                        "{} {label} {} s  {status}",
                        frames[i % frames.len()],
                        started.elapsed().as_secs()
                    );
                    let line: String = line.chars().take(LINE).collect();
                    let _ = write!(err, "\r{line:LINE$}");
                    let _ = err.flush();
                    i += 1;
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
                let _ = write!(err, "\r{:LINE$}\r", "");
                let _ = err.flush();
            })
        });
        Spinner {
            done,
            status,
            thread,
        }
    }

    /// A callback that shows each progress report on the line.
    fn updater(&self, dry_run: bool) -> impl Fn(&Progress) + Send + Sync + 'static {
        let status = Arc::clone(&self.status);
        move |p| {
            if let Ok(mut s) = status.lock() {
                *s = p.line(dry_run);
            }
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Ctrl+C while a scan or clean runs: the first press calls the action set
/// with [`ctrl::on_ctrl_c`] (stop between two files), a second one ends the
/// program as usual. With no action set, Ctrl+C behaves as always.
mod ctrl {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    type Action = Box<dyn Fn() + Send>;
    static ACTION: Mutex<Option<Action>> = Mutex::new(None);
    static PRESSES: AtomicU32 = AtomicU32::new(0);
    static INSTALLED: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn handler(kind: u32) -> i32 {
        use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
        if kind != CTRL_C_EVENT && kind != CTRL_BREAK_EVENT {
            return 0;
        }
        let action = ACTION.lock().unwrap_or_else(|e| e.into_inner());
        match action.as_ref() {
            Some(a) if PRESSES.fetch_add(1, Ordering::SeqCst) == 0 => {
                a();
                1
            }
            _ => 0,
        }
    }

    pub fn on_ctrl_c(action: impl Fn() + Send + 'static) {
        *ACTION.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(action));
        PRESSES.store(0, Ordering::SeqCst);
        if !INSTALLED.swap(true, Ordering::SeqCst) {
            // SAFETY: `handler` is a valid handler routine for the whole
            // life of the process.
            unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(handler), 1) };
        }
    }

    pub fn clear() {
        *ACTION.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
