//! `onlyclean` command line: preview and clean with the same engine the
//! service uses. Useful on Server Core, in scripts and for testing.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use onlyclean_core::report::format_bytes;
use onlyclean_core::{Config, Level, Report, builtin_providers};
use onlyclean_engine::{Options, Target, fsx};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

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
        Config::load_or_default(&config_path)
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
        Command::Config { action } => {
            match action {
                ConfigAction::Path => println!("{}", config_path.display()),
                ConfigAction::Show => print!("{}", load()?.to_toml()),
                ConfigAction::Init => {
                    if config_path.exists() {
                        bail!("{} esiste già", config_path.display());
                    }
                    Config::default().save(&config_path)?;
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

fn execute(config: &Config, args: &RunArgs, dry_run: bool) -> Result<Report> {
    let mut config = config.clone();
    if let Some(level) = args.level {
        config.level = level;
    }
    let mut providers = config.active_providers();
    if !args.only.is_empty() {
        let known: Vec<String> = builtin_providers()
            .into_iter()
            .map(|p| p.id)
            .chain(config.custom_rules.iter().map(|r| r.id()))
            .collect();
        for id in &args.only {
            if !known.contains(id) {
                bail!("categoria sconosciuta: {id} (vedi `onlyclean providers`)");
            }
        }
        // --only also enables categories that the level would leave out.
        providers = builtin_providers()
            .into_iter()
            .chain(config.custom_rules.iter().map(|r| r.to_provider()))
            .filter(|p| args.only.contains(&p.id))
            .collect();
    }
    let target = match args.users {
        Users::Current => Target::CurrentUser,
        Users::All => Target::AllUsers,
        Users::None => Target::SystemOnly,
    };
    let options = Options {
        dry_run,
        target,
        schedule_locked_on_reboot: config.schedule_locked_on_reboot,
    };
    Ok(onlyclean_engine::run(&providers, &options))
}

fn run(config: &Config, args: &RunArgs, dry_run: bool) -> Result<ExitCode> {
    let report = execute(config, args, dry_run)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report, args.verbose);
    }
    let had_errors = report.categories.iter().any(|c| c.error_count > 0);
    Ok(if had_errors {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn print_report(report: &Report, verbose: bool) {
    let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    if let Some((free, total)) = fsx::free_space(&PathBuf::from(format!("{system_drive}\\"))) {
        println!(
            "Spazio libero su {system_drive}: {} di {}",
            format_bytes(free),
            format_bytes(total)
        );
    }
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
}
