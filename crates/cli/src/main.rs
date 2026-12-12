//! `onlyclean` command line: preview and clean with the same engine the
//! service uses. Useful on Server Core, in scripts and for testing.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use onlyclean_core::report::{format_bytes, format_utc};
use onlyclean_core::{Config, Level, Progress, Report, builtin_providers};
use onlyclean_engine::{Options, Target, fsx};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("errore: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn real_main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let config_path = cli.config.clone().unwrap_or_else(default_config_path);
    let load = || {
        onlyclean_engine::load_config(&config_path)
            .with_context(|| format!("config {}", config_path.display()))
    };

    match cli.command {
        Command::Scan(args) => run(&load()?, &args, true),
        Command::Clean { args, yes } => {
            let config = load()?;
            if !yes && !args.json {
                let preview = execute(&config, &args, true)?;
                print_report(&preview, args.verbose);
                if preview.total_files() == 0 {
                    return Ok(ExitCode::SUCCESS);
                }
                print!(
                    "\nProcedere con la pulizia di {} file? [s/N] ",
                    preview.total_files()
                );
                std::io::stdout().flush()?;
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                if !matches!(
                    answer.trim().to_lowercase().as_str(),
                    "s" | "si" | "sì" | "y" | "yes"
                ) {
                    println!("Annullato.");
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
            println!("Livello: {}\n", config.level);
            for p in builtin_providers() {
                let on = if config.is_enabled(&p) { "[x]" } else { "[ ]" };
                let min = p.min_level.map_or("manuale".to_string(), |l| l.to_string());
                println!("{on} {:<24} {:<34} livello: {min}", p.id, p.name);
            }
            for r in &config.custom_rules {
                let on = if r.enabled { "[x]" } else { "[ ]" };
                println!("{on} {:<24} {:<34} {}", r.id(), r.name, r.path);
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Service { action } => service(action),
        Command::Config { action } => {
            match action {
                ConfigAction::Path => println!("{}", config_path.display()),
                ConfigAction::Show => print!("{}", load()?.to_toml()),
                ConfigAction::Init => {
                    if config_path.exists() {
                        bail!("{} esiste già", config_path.display());
                    }
                    onlyclean_engine::machine_defaults().save(&config_path)?;
                    println!("Creato {}", config_path.display());
                }
                ConfigAction::Check { file } => {
                    let text = std::fs::read_to_string(&file)
                        .with_context(|| file.display().to_string())?;
                    Config::from_toml(&text)?;
                    println!("{}: valida", file.display());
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
        Request::Clean(_) => Some(("Pulizia", false)),
        Request::Scan(_) => Some(("Analisi", true)),
        _ => None,
    };
    let response = match run_kind {
        Some((label, dry_run)) => {
            let spinner = (!json).then(|| Spinner::start(label));
            let update = spinner.as_ref().map(|s| s.updater(dry_run));
            ctrl::on_ctrl_c(|| {
                eprintln!(
                    "\nAnnullamento richiesto: attendo il servizio (Ctrl+C di nuovo per uscire)..."
                );
                if let Ok(Response::Denied { message } | Response::Error { message }) =
                    call(&Request::Cancel)
                {
                    eprintln!("Annullamento non riuscito: {message}");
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
                "Servizio OnlyClean {} (protocollo {})",
                s.version, s.protocol
            );
            println!(
                "Utente: {}{}",
                s.caller,
                if s.caller_is_admin {
                    " (amministratore)"
                } else {
                    ""
                }
            );
            println!("Configurazione: {}", s.config_path);
            println!("Pulizia in corso: {}", if s.busy { "sì" } else { "no" });
            if let Some(t) = s.paused_until {
                println!("Pulizie automatiche sospese fino a {} (UTC)", format_utc(t));
            }
            match s.last_run {
                Some(r) => print_run(&r),
                None => println!("Nessuna pulizia ancora eseguita."),
            }
        }
        Response::History { runs } => {
            if runs.is_empty() {
                println!("Nessuna pulizia registrata.");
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
        Response::Progress(_) => bail!("risposta inattesa dal servizio"),
        Response::Config { config } => print!("{}", config.to_toml()),
        Response::Ok => println!("Fatto."),
        Response::Busy => {
            eprintln!("Il servizio sta già eseguendo una pulizia: riprova tra poco.");
            return Ok(ExitCode::from(1));
        }
        Response::Denied { message } => {
            eprintln!("Non consentito: {message}");
            return Ok(ExitCode::from(1));
        }
        Response::Error { message } => bail!(message),
    }
    Ok(ExitCode::SUCCESS)
}

fn print_run(r: &onlyclean_ipc::RunSummary) {
    println!(
        "  {}  {:<15} {:<22} liberati {:>10} ({} file){}{}",
        format_utc(r.started),
        r.trigger.label(),
        r.scope,
        format_bytes(r.deleted_bytes),
        r.deleted_files,
        if r.errors > 0 {
            format!(", {} errori", r.errors)
        } else {
            String::new()
        },
        if r.cancelled { ", annullata" } else { "" }
    );
}

fn execute(config: &Config, args: &RunArgs, dry_run: bool) -> Result<Report> {
    // --only also enables categories that the level would leave out.
    let providers = config
        .select_providers(args.level, &args.only)
        .map_err(|e| anyhow::anyhow!("{e} (vedi `onlyclean providers`)"))?;
    let target = match args.users {
        Users::Current => Target::CurrentUser,
        Users::All => Target::AllUsers,
        Users::None => Target::SystemOnly,
    };
    let spinner = (!args.json).then(|| Spinner::start(if dry_run { "Analisi" } else { "Pulizia" }));
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = Arc::clone(&cancel);
        ctrl::on_ctrl_c(move || {
            cancel.store(true, Ordering::SeqCst);
            eprintln!("\nAnnullamento in corso (Ctrl+C di nuovo per uscire)...");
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
            "Analisi (nessun file viene eliminato)"
        } else {
            "Pulizia"
        }
    );
    for c in &report.categories {
        let mut line = format!(
            "  {:<34} {:>8} file {:>10}",
            c.name,
            c.files,
            format_bytes(c.bytes)
        );
        if !report.dry_run {
            line.push_str(&format!(
                "   eliminati {:>10}",
                format_bytes(c.deleted_bytes)
            ));
            if c.locked_files > 0 {
                line.push_str(&format!("   in uso {}", c.locked_files));
            }
        }
        if c.error_count > 0 {
            line.push_str(&format!("   errori {}", c.error_count));
        }
        println!("{line}");
        if verbose {
            for r in &c.roots {
                println!("      cartella: {r}");
            }
            for r in &c.refused {
                println!("      RIFIUTATA: {r}");
            }
            for (p, s) in c.largest.iter().take(5) {
                println!("      {:>10}  {p}", format_bytes(*s));
            }
            for e in &c.errors {
                println!("      errore: {e}");
            }
        } else if !c.refused.is_empty() {
            println!(
                "      {} cartelle rifiutate dalla protezione (usa -v)",
                c.refused.len()
            );
        }
    }
    println!(
        "\n  {:<34} {:>8} file {:>10}",
        "Totale",
        report.total_files(),
        format_bytes(report.total_bytes())
    );
    if !report.dry_run {
        println!(
            "  Liberati: {} ({} file)",
            format_bytes(report.deleted_bytes()),
            report.deleted_files()
        );
        let scheduled: u64 = report
            .categories
            .iter()
            .map(|c| c.scheduled_on_reboot)
            .sum();
        if scheduled > 0 {
            println!("  {scheduled} file in uso verranno eliminati al prossimo riavvio.");
        }
    }
    for n in &report.notes {
        println!("\nNota: {n}");
    }
    // Measured after the run, so after a clean it shows the space gained.
    let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    if let Some((free, total)) = fsx::free_space(&PathBuf::from(format!("{system_drive}\\"))) {
        println!(
            "\nSpazio libero su {system_drive}{}: {} di {}",
            if report.dry_run {
                ""
            } else {
                " dopo la pulizia"
            },
            format_bytes(free),
            format_bytes(total)
        );
    }
}

/// Width of the progress line on stderr.
const LINE: usize = 100;

/// While a scan or clean runs, shows "Pulizia in corso... 12 s" and the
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
                        "{} {label} in corso... {} s  {status}",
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
