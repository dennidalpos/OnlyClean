//! OnlyClean engine: turns the active providers into folders, checks them
//! with the safety [`guard::Guard`] and scans or cleans them.

pub mod browser;
pub mod clean;
pub mod context;
pub mod fsx;
pub mod guard;
pub mod handle;
pub mod impersonate;
pub mod recycle;

use browser::BrowserLock;
pub use clean::ProgressFn;
use clean::{Matcher, RunOptions, Ticker, process_browser_root, process_file, process_root};
use context::{Profile, expand_template, resolve_wildcards};
use guard::Guard;
use onlyclean_core::provider::builtin_files;
use onlyclean_core::{
    Action, CategoryReport, Filter, Kind, ProviderDef, Report, Scope, category_name,
};
use onlyclean_i18n::{Msg, pick, t};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Registry key written by the installer (`msiexec ... LEVEL=light`).
pub const MACHINE_KEY: &str = r"SOFTWARE\OnlyClean";

/// Defaults for this machine: [`onlyclean_core::Config::default`] with the
/// level chosen at install time, when there is one.
pub fn machine_defaults() -> onlyclean_core::Config {
    let mut config = onlyclean_core::Config::default();
    let level = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(MACHINE_KEY)
        .and_then(|k| k.get_value::<String, _>("DefaultLevel"));
    if let Ok(level) = level
        && let Ok(level) = level.trim().parse()
    {
        config.level = level;
    }
    config
}

/// The configuration file, or the machine defaults when it does not exist.
pub fn load_config(
    path: &std::path::Path,
) -> Result<onlyclean_core::Config, onlyclean_core::ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            onlyclean_core::Config::from_toml_with_default_level(&text, machine_defaults().level)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(machine_defaults()),
        Err(source) => Err(onlyclean_core::ConfigError::Read {
            path: path.display().to_string(),
            source,
        }),
    }
}

/// Whose profiles the per-user categories clean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Only the account running the process.
    CurrentUser,
    /// Every real user profile of the machine (needs elevation).
    AllUsers,
    /// No profile: system categories only (e.g. at boot, if chosen).
    SystemOnly,
    /// These profiles only (e.g. the user who just logged on).
    Profiles(Vec<Profile>),
}

#[derive(Clone)]
pub struct Options {
    pub dry_run: bool,
    pub target: Target,
    pub schedule_locked_on_reboot: bool,
    /// The run stops between two files as soon as any of these is true
    /// (Cancel, service shutdown, client gone).
    pub cancel: Vec<Arc<AtomicBool>>,
    /// Called at the start of each category and a few times a second.
    pub progress: Option<ProgressFn>,
    /// Running as LocalSystem: clean the per-user folders of a logged-on
    /// user with that user's token ([`impersonate`]).
    pub impersonate_users: bool,
}

impl Options {
    pub fn new(dry_run: bool, target: Target) -> Options {
        Options {
            dry_run,
            target,
            schedule_locked_on_reboot: false,
            cancel: Vec::new(),
            progress: None,
            impersonate_users: false,
        }
    }
}

/// One concrete folder to process.
struct Job {
    root: PathBuf,
    filter: Filter,
    /// The profile a per-user root was expanded for.
    owner: Option<Profile>,
}

/// Scans (`dry_run`) or cleans the given providers.
pub fn run(providers: &[ProviderDef], options: &Options) -> Report {
    let elevated = fsx::is_elevated();
    let mut report = Report {
        dry_run: options.dry_run,
        ..Report::default()
    };

    let mut target = options.target.clone();
    if target == Target::AllUsers && !elevated {
        report.notes.push(Msg::new(|| {
            t!(
                "Tutti gli utenti richiede privilegi di amministratore: pulito solo l'utente \
                 corrente.",
                "All users needs administrator rights: only the current user was cleaned."
            )
        }));
        target = Target::CurrentUser;
    }
    let profiles: Vec<Profile> = match &target {
        Target::CurrentUser => Profile::current().into_iter().collect(),
        Target::AllUsers => context::all_profiles(),
        Target::SystemOnly => Vec::new(),
        Target::Profiles(p) => p.clone(),
    };
    let guard = Guard::new(&profiles);
    let run_opts = RunOptions {
        dry_run: options.dry_run,
        schedule_locked_on_reboot: options.schedule_locked_on_reboot && elevated,
        cancel: options.cancel.clone(),
        impersonate_users: options.impersonate_users,
        ticker: options
            .progress
            .clone()
            .map(|send| Ticker::new(send, providers.len())),
    };

    let mut skipped_system = Vec::new();
    for (index, provider) in providers.iter().enumerate() {
        if run_opts.cancelled() {
            break;
        }
        if let Some(ticker) = &run_opts.ticker {
            ticker.start(index + 1, &provider.id, &provider.name);
        }
        // Built-in system categories are pointless without elevation; custom
        // folders run with whatever access the caller has.
        if provider.builtin && provider.scope == Scope::System && !elevated {
            skipped_system.push(provider);
            continue;
        }
        if provider.scope == Scope::PerUser && profiles.is_empty() {
            continue;
        }
        if skip_while_service_active(provider, options.dry_run, fsx::service_active) {
            report.notes.push(Msg::new(|| {
                t!(
                    "{} saltata: il servizio Windows Update è attivo e potrebbe usare quei file. \
                     Riprova più tardi.",
                    "{} skipped: the Windows Update service is running and may use those files. \
                     Try again later.",
                    category_name(&provider.id, &provider.name)
                )
            }));
            continue;
        }
        let mut cat = CategoryReport::new(&provider.id, &provider.name);
        // Moving to the recycle bin goes by path through the shell: with
        // administrator or SYSTEM rights it could be redirected by a link,
        // so there the rule only reports.
        let only_lists = provider.action == Action::RecycleBin && elevated && !options.dry_run;
        if only_lists {
            report.notes.push(Msg::new(|| {
                t!(
                    "{}: file solo elencati e lasciati al loro posto, perché dal servizio o \
                     con privilegi di amministratore lo spostamento nel cestino non si esegue. \
                     Per liberare spazio usa l'azione \"elimina\", oppure \"onlyclean clean\" \
                     senza privilegi.",
                    "{}: files only listed and left where they are, because the service and \
                     administrator rights never move to the recycle bin. To free space use the \
                     \"delete\" action, or \"onlyclean clean\" without privileges.",
                    category_name(&provider.id, &provider.name)
                )
            }));
        }
        let action = if only_lists {
            Action::ReportOnly
        } else {
            provider.action
        };
        match provider.kind {
            Kind::RecycleBin => recycle_bin(&target, &profiles, &guard, &run_opts, &mut cat),
            Kind::Folders => match Matcher::new(&provider.filter) {
                // An invalid custom pattern: the category is reported with
                // its error and the run goes on with the next one.
                Err(e) => cat.error(e),
                Ok(matcher) => {
                    let mut open_browsers: Vec<String> = Vec::new();
                    for job in jobs(provider, &profiles, &mut cat) {
                        let _as_user = job
                            .owner
                            .as_ref()
                            .and_then(|p| run_opts.as_user(p.sid.as_deref()));
                        let browser = job
                            .owner
                            .as_ref()
                            .and_then(|p| BrowserLock::of(&provider.id, &job.root, p));
                        match guard.check_job(&job.root, job.owner.as_ref()) {
                            Ok(root) => {
                                cat.roots.push(root.display().to_string());
                                let open = process_browser_root(
                                    &root,
                                    &job.filter,
                                    &matcher,
                                    action,
                                    &run_opts,
                                    &mut cat,
                                    browser.as_ref(),
                                );
                                if let Some(b) = browser.filter(|_| open)
                                    && !b.name.is_empty()
                                    && !open_browsers.contains(&b.name)
                                {
                                    open_browsers.push(b.name);
                                }
                            }
                            Err(reason) => cat.refused.push(reason),
                        }
                    }
                    if provider.builtin {
                        for template in builtin_files(&provider.id) {
                            let file = expand_template(template, None)
                                .and_then(|path| guard.check_file(Path::new(&path)));
                            match file {
                                Ok(file) => {
                                    if process_file(
                                        &file,
                                        &provider.filter,
                                        &matcher,
                                        action,
                                        &run_opts,
                                        &mut cat,
                                    ) {
                                        cat.roots.push(file.display().to_string());
                                    }
                                }
                                Err(reason) => cat.refused.push(reason),
                            }
                        }
                    }
                    if !open_browsers.is_empty() {
                        report.notes.push(Msg::new(|| {
                            t!(
                                "Cache lasciate perché il programma è aperto: {}. Chiudilo e \
                                 riprova.",
                                "Caches left alone because the program is open: {}. Close it \
                                 and try again.",
                                open_browsers.join(", ")
                            )
                        }));
                    }
                }
            },
        }
        if let Some(ticker) = &run_opts.ticker {
            ticker.finish(&cat);
        }
        report.categories.push(cat);
    }
    if run_opts.cancelled() {
        report.cancelled = true;
        report.notes.push(Msg::new(|| {
            pick("Interrotto prima del termine.", "Stopped before the end.").into()
        }));
    }
    if !skipped_system.is_empty() {
        report.notes.push(Msg::new(|| {
            t!(
                "Categorie di sistema saltate (servono privilegi di amministratore): {}.",
                "System categories skipped (they need administrator rights): {}.",
                skipped_system
                    .iter()
                    .map(|p| category_name(&p.id, &p.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }));
    }
    report
}

/// Categories that must not be cleaned while a Windows service uses them:
/// `(provider id, service name)`.
const SERVICE_OWNED: &[(&str, &str)] = &[("wu_download", "wuauserv")];

/// True when a clean (not a scan) of this provider must be skipped because
/// the service that owns its files is active. A service that cannot be
/// queried counts as active, to stay on the safe side.
fn skip_while_service_active(
    provider: &ProviderDef,
    dry_run: bool,
    service_active: impl Fn(&str) -> Option<bool>,
) -> bool {
    !dry_run
        && SERVICE_OWNED
            .iter()
            .any(|(id, service)| provider.id == *id && service_active(service).unwrap_or(true))
}

/// Expands the provider's templates into existing folders.
fn jobs(provider: &ProviderDef, profiles: &[Profile], cat: &mut CategoryReport) -> Vec<Job> {
    let contexts: Vec<Option<&Profile>> = match provider.scope {
        Scope::System => vec![None],
        Scope::PerUser => profiles.iter().map(Some).collect(),
    };
    let mut out: Vec<Job> = Vec::new();
    for profile in contexts {
        for template in &provider.roots {
            match expand_template(template, profile) {
                Ok(path) => {
                    for root in resolve_wildcards(&path) {
                        if !out.iter().any(|j| j.root == root) {
                            out.push(Job {
                                root,
                                filter: provider.filter.clone(),
                                owner: profile.cloned(),
                            });
                        }
                    }
                }
                Err(e) => cat.error(e),
            }
        }
    }
    out
}

/// Everything in a user's folder of `$Recycle.Bin` but its own desktop.ini,
/// which makes Explorer show it as a bin. One inside a deleted folder goes
/// with that folder.
fn bin_filter() -> (Filter, Matcher) {
    let filter = Filter {
        remove_empty_dirs: true,
        ..Filter::default()
    };
    let matcher = Matcher::new(&filter)
        .expect("no patterns to be invalid")
        .keep_in_root("desktop.ini");
    (filter, matcher)
}

fn recycle_bin(
    target: &Target,
    profiles: &[Profile],
    guard: &Guard,
    opts: &RunOptions,
    cat: &mut CategoryReport,
) {
    if *target == Target::CurrentUser {
        cat.roots.push(
            pick(
                "Cestino dell'utente corrente (tutti i dischi)",
                "Recycle bin of the current user (all drives)",
            )
            .into(),
        );
        let Some((bytes, items)) = fsx::recycle_bin_query() else {
            return cat.error(Msg::new(|| {
                pick(
                    "impossibile leggere il cestino",
                    "cannot read the recycle bin",
                )
                .into()
            }));
        };
        cat.files = items;
        cat.bytes = bytes;
        if !opts.dry_run && items > 0 {
            match fsx::recycle_bin_empty() {
                Ok(()) => {
                    cat.deleted_files = items;
                    cat.deleted_bytes = bytes;
                }
                Err(e) => cat.error(Msg::new(|| {
                    t!("svuotamento cestino: {e}", "emptying the recycle bin: {e}")
                })),
            }
        }
        return;
    }
    // All users: walk each profile's own folder in every drive's $Recycle.Bin.
    let (filter, matcher) = bin_filter();
    for drive in fsx::fixed_drives() {
        for sid in profiles.iter().filter_map(|p| p.sid.as_deref()) {
            let root = drive.join("$Recycle.Bin").join(sid);
            if !root.is_dir() {
                continue;
            }
            let _as_user = opts.as_user(Some(sid));
            match guard.check_job(&root, None) {
                Ok(root) => {
                    cat.roots.push(root.display().to_string());
                    process_root(&root, &filter, &matcher, Action::Delete, opts, cat);
                }
                Err(reason) => cat.refused.push(reason),
            }
        }
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    use onlyclean_core::{CustomRule, Progress};
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;

    fn folder_rule(name: &str, dir: &std::path::Path) -> ProviderDef {
        std::fs::write(dir.join("a.tmp"), b"12345").unwrap();
        CustomRule {
            name: name.into(),
            path: dir.display().to_string(),
            ..CustomRule::default()
        }
        .to_provider()
    }

    #[test]
    fn reports_each_category_and_stops_when_cancelled() {
        let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let providers = [folder_rule("uno", d1.path()), folder_rule("due", d2.path())];
        let seen = Arc::new(Mutex::new(Vec::<Progress>::new()));

        // Scan both: one frame per category start, totals carried over.
        let mut options = Options::new(true, Target::SystemOnly);
        let sink = Arc::clone(&seen);
        options.progress = Some(Arc::new(move |p| sink.lock().unwrap().push(p.clone())));
        let report = run(&providers, &options);
        assert!(!report.cancelled);
        let frames: Vec<(usize, String, u64)> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|p| (p.index, p.category.clone(), p.files))
            .collect();
        assert_eq!(frames, vec![(1, "uno".into(), 0), (2, "due".into(), 1)]);

        // Cancel from the first progress frame: nothing after it runs.
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let mut options = Options::new(false, Target::SystemOnly);
        options.cancel = vec![Arc::clone(&cancel)];
        options.progress = Some(Arc::new(move |_| flag.store(true, Ordering::SeqCst)));
        let report = run(&providers, &options);
        assert!(report.cancelled);
        assert_eq!(report.deleted_files(), 0);
        assert!(d1.path().join("a.tmp").exists() && d2.path().join("a.tmp").exists());
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("Interrotto") || n.contains("Stopped"))
        );
    }

    #[test]
    fn only_the_desktop_ini_of_the_bin_itself_stays() {
        let t = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(t.path()).unwrap();
        let root = handle::without_verbatim(root);
        let deleted = root.join("$RABC123").join("Pictures");
        std::fs::create_dir_all(&deleted).unwrap();
        for file in [
            root.join("Desktop.ini"),
            root.join("$IABC123"),
            root.join("$RABC123").join("desktop.ini"),
            deleted.join("desktop.ini"),
            deleted.join("a.jpg"),
        ] {
            std::fs::write(file, b"x").unwrap();
        }
        let (filter, matcher) = bin_filter();
        let opts = RunOptions {
            dry_run: false,
            schedule_locked_on_reboot: false,
            cancel: Vec::new(),
            impersonate_users: false,
            ticker: None,
        };
        let mut cat = CategoryReport::new("recycle_bin", "bin");
        process_root(&root, &filter, &matcher, Action::Delete, &opts, &mut cat);
        assert_eq!((cat.deleted_files, cat.error_count), (4, 0), "{cat:?}");
        let left: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["Desktop.ini"]);
    }

    #[test]
    fn invalid_pattern_reports_the_category_and_keeps_totals() {
        let (d1, d2, d3) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let bad = CustomRule {
            name: "rotta".into(),
            path: d2.path().display().to_string(),
            include: vec!["[".into()],
            ..CustomRule::default()
        }
        .to_provider();
        std::fs::write(d2.path().join("a.tmp"), b"x").unwrap();
        let providers = [
            folder_rule("uno", d1.path()),
            bad,
            folder_rule("due", d3.path()),
        ];
        let seen = Arc::new(Mutex::new(Vec::<Progress>::new()));
        let mut options = Options::new(true, Target::SystemOnly);
        let sink = Arc::clone(&seen);
        options.progress = Some(Arc::new(move |p| sink.lock().unwrap().push(p.clone())));
        let report = run(&providers, &options);

        let names: Vec<&str> = report.categories.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["uno", "rotta", "due"]);
        assert!(!report.categories[1].errors.is_empty());
        assert_eq!(report.categories[1].files, 0);
        let frames: Vec<(usize, u64)> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|p| (p.index, p.files))
            .collect();
        assert_eq!(frames, vec![(1, 0), (2, 1), (3, 1)]);
        assert_eq!(report.categories[2].files, 1);
    }
}

#[cfg(test)]
mod service_owned_tests {
    use super::*;

    fn provider(id: &str) -> ProviderDef {
        onlyclean_core::builtin_providers()
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
    }

    #[test]
    fn wu_download_waits_for_windows_update() {
        let wu = provider("wu_download");
        assert!(skip_while_service_active(&wu, false, |_| Some(true)));
        assert!(!skip_while_service_active(&wu, false, |_| Some(false)));
        assert!(
            skip_while_service_active(&wu, false, |_| None),
            "unknown state = active"
        );
        assert!(
            !skip_while_service_active(&wu, true, |_| Some(true)),
            "a scan is always allowed"
        );
        let temp = provider("user_temp");
        assert!(!skip_while_service_active(&temp, false, |_| Some(true)));
    }

    /// Every existing folder of a built-in per-user category passes the
    /// guard for its own profile: nothing is refused as protected.
    #[test]
    fn builtin_user_roots_pass_the_guard() {
        let profile = Profile::current().unwrap();
        let guard = Guard::new(std::slice::from_ref(&profile));
        for p in onlyclean_core::builtin_providers() {
            if p.scope != Scope::PerUser || p.kind != Kind::Folders {
                continue;
            }
            let mut cat = CategoryReport::new(&p.id, &p.name);
            for job in jobs(&p, std::slice::from_ref(&profile), &mut cat) {
                if let Err(reason) = guard.check_job(&job.root, Some(&profile)) {
                    // A link on this machine is refused on purpose.
                    assert!(
                        reason.contains("collegamento") || reason.contains("link"),
                        "{}: {reason}",
                        p.id
                    );
                }
            }
            assert!(cat.errors.is_empty(), "{}: {:?}", p.id, cat.errors);
        }
    }

    #[test]
    fn queries_real_services() {
        assert!(fsx::service_active("wuauserv").is_some());
        assert_eq!(fsx::service_active("OnlyClean-no-such-service"), None);
    }
}
