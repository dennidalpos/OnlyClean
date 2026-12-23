//! Service logic: configuration, triggers, request handling and history.

use crate::log;
use crate::win::{self, Caller};
use onlyclean_core::report::format_bytes;
use onlyclean_core::{Config, Hive, ProviderDef, Report, Scope};
use onlyclean_engine::context::all_profiles;
use onlyclean_engine::{Options, ProgressFn, Target, fsx};
use onlyclean_i18n::{Msg, pick, plural, t};
use onlyclean_ipc::ALL_USERS_SCOPE;
use onlyclean_ipc::{
    PROTOCOL_VERSION, Request, Response, RunRequest, RunSummary, Status, Trigger, now_unix,
};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Builds a log line in English: the service log and the Event Log are
/// English only, whatever the language of the request being served.
fn en<R>(f: impl FnOnce() -> R) -> R {
    onlyclean_i18n::with_lang(onlyclean_i18n::Lang::En, f)
}

/// Data folder: owned by Administrators; SYSTEM and Administrators full
/// control, Users read only.
pub const DATA_DIR_SDDL: &str = "O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
/// config.toml: SYSTEM and Administrators may change it; Users may read it.
/// Its owner is left as it is: [`App::load_config`] trusts it by its owner.
pub(crate) const CONFIG_FILE_SDDL: &str = "D:PAI(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;BU)";
/// state.json, history.jsonl and logs\: owned by Administrators, SYSTEM and
/// Administrators only. They name the users who cleaned, which a standard
/// user may not read.
const PRIVATE_DIR_SDDL: &str = "O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
const PRIVATE_FILE_SDDL: &str = "O:BAD:PAI(A;;FA;;;SY)(A;;FA;;;BA)";
/// Owners trusted for config.toml: SYSTEM, Administrators, TrustedInstaller.
const TRUSTED_OWNERS: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

const TICK: Duration = Duration::from_secs(60);
const BOOT_WINDOW_MS: u64 = 15 * 60 * 1000;
const LOW_DISK_COOLDOWN_SECS: u64 = 6 * 3600;
/// Runs kept in history.jsonl. The file is rewritten only once it holds
/// `HISTORY_TRIM_AT` lines, so not after every clean.
const HISTORY_MAX_LINES: usize = 500;
const HISTORY_TRIM_AT: usize = HISTORY_MAX_LINES + 50;

#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub history: PathBuf,
    pub log: PathBuf,
    /// Backups of the HKLM registry entries removed on request.
    pub backups: PathBuf,
}

impl Paths {
    pub fn new(dir: PathBuf) -> Paths {
        Paths {
            config: dir.join("config.toml"),
            state: dir.join("state.json"),
            history: dir.join("history.jsonl"),
            log: dir.join("logs").join("service.log"),
            backups: dir.join("backups"),
            dir,
        }
    }

    pub fn default_dir() -> PathBuf {
        std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| r"C:\ProgramData".into())
            .join("OnlyClean")
    }
}

/// Persistent scheduler state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub paused_until: Option<u64>,
    pub last_interval_run: Option<u64>,
    pub last_low_disk_run: Option<u64>,
    pub last_run: Option<RunSummary>,
    /// Installed package (ProductCode, or version) whose first start
    /// already restarted the trays the installer closed.
    pub tray_started_for: Option<String>,
}

pub enum Event {
    Stop,
    Logon(u32),
    ConfigChanged,
}

/// A scan or clean in progress, for `Request::Cancel`.
struct Running {
    id: u64,
    cancel: Arc<AtomicBool>,
    /// SID of the client that started it; `None` for automatic runs.
    owner: Option<String>,
    dry_run: bool,
}

/// Progress frames for one client: where to send them, and a flag the
/// sender sets when the client is gone (which stops the run).
pub struct ProgressSink {
    pub send: ProgressFn,
    pub gone: Arc<AtomicBool>,
}

pub struct App {
    pub paths: Paths,
    /// Running as the real service: data folder hardened, owners checked.
    hardened: bool,
    busy: Mutex<()>,
    pub cancel: Arc<AtomicBool>,
    state: Mutex<State>,
    events: Sender<Event>,
    runs: Mutex<Vec<Running>>,
    next_run: AtomicU64,
}

impl App {
    pub fn new(paths: Paths, hardened: bool, events: Sender<Event>) -> std::io::Result<App> {
        if !hardened {
            std::fs::create_dir_all(paths.log.parent().expect("log has a parent"))?;
            log::enable_file();
        } else {
            harden_folders(&paths)?;
            // Before the log is opened: a user who made these files before the
            // install would stay their owner and read what is written there.
            // Also fixes files written by versions before 0.2.8.
            let old_log = log::rotated(&paths.log);
            for file in [&paths.log, &old_log, &paths.state, &paths.history] {
                if file.exists() {
                    win::set_protected_dacl(file, PRIVATE_FILE_SDDL)?;
                }
            }
            // Not before: a link in the data folder would lead the log away.
            log::enable_file();
            match std::fs::symlink_metadata(&paths.config) {
                Ok(metadata) if metadata.is_file() => {
                    win::set_protected_dacl(&paths.config, CONFIG_FILE_SDDL)?;
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        let state = std::fs::read(&paths.state)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Ok(App {
            paths,
            hardened,
            busy: Mutex::new(()),
            cancel: Arc::new(AtomicBool::new(false)),
            state: Mutex::new(state),
            events,
            runs: Mutex::new(Vec::new()),
            next_run: AtomicU64::new(1),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// True on the first start of an installed package: after an install
    /// or upgrade, not after a reboot or a service restart.
    pub fn tray_restart_due(&self, install_id: &str) -> bool {
        self.state().tray_started_for.as_deref() != Some(install_id)
    }

    pub fn mark_tray_restarted(&self, install_id: &str) {
        let mut state = self.state();
        state.tray_started_for = Some(install_id.into());
        self.save_state(&state);
    }

    /// Opens a file of the data folder for writing: as the real service, a
    /// new file is created readable by SYSTEM and Administrators only.
    fn open_private(&self, path: &std::path::Path, append: bool) -> std::io::Result<std::fs::File> {
        if self.hardened {
            win::open_with_sddl(path, PRIVATE_FILE_SDDL, append)
        } else {
            std::fs::OpenOptions::new()
                .create(true)
                .write(!append)
                .truncate(!append)
                .append(append)
                .open(path)
        }
    }

    fn save_state(&self, state: &State) {
        if let Ok(bytes) = serde_json::to_vec_pretty(state) {
            let tmp = self.paths.state.with_extension("json.tmp");
            // A new file each time, so it gets the private DACL; the rename
            // keeps it.
            let _ = std::fs::remove_file(&tmp);
            if self
                .open_private(&tmp, false)
                .and_then(|mut f| f.write_all(&bytes))
                .and_then(|()| std::fs::rename(&tmp, &self.paths.state))
                .is_err()
            {
                log::warn("cannot save the service state");
            }
        }
    }

    /// The configuration, or the defaults when it is missing, invalid or
    /// written by someone who is not an administrator.
    pub fn load_config(&self) -> Config {
        if self.hardened {
            match std::fs::symlink_metadata(&self.paths.config) {
                Ok(metadata) if metadata.is_file() => match win::owner_sid(&self.paths.config) {
                    Ok(owner) if TRUSTED_OWNERS.contains(&owner.as_str()) => {}
                    Ok(owner) => {
                        log::error(&format!(
                            "{} belongs to {owner}, not to an administrator: ignored, using the default settings",
                            self.paths.config.display()
                        ));
                        return onlyclean_engine::machine_defaults();
                    }
                    Err(error) => {
                        log::error(&format!(
                            "cannot verify the owner of {}: {error}; using the default settings",
                            self.paths.config.display()
                        ));
                        return onlyclean_engine::machine_defaults();
                    }
                },
                Ok(_) => {
                    log::error(&format!(
                        "{} is not a regular file: ignored, using the default settings",
                        self.paths.config.display()
                    ));
                    return onlyclean_engine::machine_defaults();
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    log::error(&format!(
                        "cannot inspect {}: {error}; using the default settings",
                        self.paths.config.display()
                    ));
                    return onlyclean_engine::machine_defaults();
                }
            }
        }
        match onlyclean_engine::load_config(&self.paths.config) {
            Ok(c) => c,
            Err(e) => {
                log::error(&en(|| format!("{e}: using the default settings")));
                onlyclean_engine::machine_defaults()
            }
        }
    }

    fn is_paused(&self) -> bool {
        self.state().paused_until.is_some_and(|t| t > now_unix())
    }

    fn append_history(&self, summary: &RunSummary) {
        let Ok(line) = serde_json::to_string(summary) else {
            return;
        };
        let path = &self.paths.history;
        if let Ok(mut f) = self.open_private(path, true) {
            let _ = writeln!(f, "{line}");
        }
        // Trim now and then so the file never grows without bound.
        if let Some(keep) = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| trimmed_history(&text))
        {
            let _ = self
                .open_private(path, false)
                .and_then(|mut f| f.write_all(keep.as_bytes()));
        }
    }

    /// The last `limit` runs `caller` may see, newest first, without SIDs.
    pub fn history(&self, limit: usize, caller: &Caller) -> Vec<RunSummary> {
        let text = std::fs::read_to_string(&self.paths.history).unwrap_or_default();
        visible_runs(&text, limit, caller)
    }

    fn runs(&self) -> std::sync::MutexGuard<'_, Vec<Running>> {
        self.runs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs the engine and records the result. Cleans are serialized: a
    /// manual clean while another runs gets `None` (busy). `owner` is the SID
    /// of the client that asked, `None` for automatic runs. `scope_sid` is
    /// the SID of the one user the run is for, kept in the history.
    #[allow(clippy::too_many_arguments)]
    fn execute(
        &self,
        providers: &[ProviderDef],
        target: Target,
        dry_run: bool,
        trigger: Trigger,
        scope: String,
        scope_sid: Option<String>,
        wait: bool,
        owner: Option<String>,
        sink: Option<ProgressSink>,
    ) -> Option<Report> {
        let _guard = if dry_run {
            None
        } else if wait {
            Some(self.busy.lock().unwrap_or_else(|e| e.into_inner()))
        } else {
            Some(self.busy.try_lock().ok()?)
        };
        let config = self.load_config();
        let started = now_unix();
        let clock = Instant::now();

        let id = self.next_run.fetch_add(1, Ordering::Relaxed);
        let run_cancel = Arc::new(AtomicBool::new(false));
        self.runs().push(Running {
            id,
            cancel: Arc::clone(&run_cancel),
            owner,
            dry_run,
        });
        let mut cancel = vec![Arc::clone(&self.cancel), run_cancel];
        let mut progress = None;
        if let Some(sink) = sink {
            cancel.push(sink.gone);
            progress = Some(sink.send);
        }
        let options = Options {
            dry_run,
            target,
            schedule_locked_on_reboot: config.schedule_locked_on_reboot,
            cancel,
            progress,
            impersonate_users: true,
        };
        let report = onlyclean_engine::run(providers, &options);
        self.runs().retain(|r| r.id != id);
        if !dry_run {
            let summary = RunSummary {
                sid: scope_sid,
                ..RunSummary::from_report(
                    &report,
                    started,
                    clock.elapsed().as_millis() as u64,
                    trigger,
                    scope.clone(),
                )
            };
            log::event(&en(|| {
                format!(
                    "Clean {} ({}){}: freed {} in {} {}, {} in use, {} {}, {:.1} s",
                    trigger.label(),
                    summary.scope_label(),
                    if report.cancelled { " cancelled" } else { "" },
                    format_bytes(summary.deleted_bytes),
                    summary.deleted_files,
                    plural(summary.deleted_files, "file", "files"),
                    summary.locked_files,
                    summary.errors,
                    plural(summary.errors, "error", "errors"),
                    summary.duration_ms as f64 / 1000.0
                )
            }));
            for line in en(|| category_lines(&report)) {
                log::info(&line);
            }
            for line in en(|| note_lines(&report)) {
                log::info(&line);
            }
            if let Some(line) = refused_summary(&report) {
                log::warn(&line);
            }
            for line in en(|| refused_lines(&report)) {
                log::warn_file(&line);
            }
            for line in en(|| error_lines(&report)) {
                log::warn_file(&line);
            }
            self.append_history(&summary);
            let mut state = self.state();
            state.last_run = Some(summary);
            self.save_state(&state);
        }
        Some(report)
    }

    /// Automatic run for a trigger, unless paused.
    fn auto_run(&self, trigger: Trigger, config: &Config) {
        if self.is_paused() {
            log::info(&en(|| format!("{} clean skipped: paused", trigger.label())));
            return;
        }
        let providers = config.active_providers();
        self.execute(
            &providers,
            Target::AllUsers,
            false,
            trigger,
            ALL_USERS_SCOPE.into(),
            None,
            true,
            None,
            None,
        );
    }

    fn logon_run(&self, session_id: u32) {
        let config = self.load_config();
        if !config.triggers.on_logon || self.is_paused() {
            return;
        }
        let Some((sid, name)) = win::session_user(session_id) else {
            return log::warn(&format!("cannot tell the user of session {session_id}"));
        };
        let Some(profile) = all_profiles()
            .into_iter()
            .find(|p| p.sid.as_deref() == Some(sid.as_str()))
        else {
            return log::warn(&format!("profile of {name} not found"));
        };
        // Only the user's own categories: the machine was cleaned at boot.
        let providers: Vec<ProviderDef> = config
            .active_providers()
            .into_iter()
            .filter(|p| p.scope == Scope::PerUser)
            .collect();
        self.execute(
            &providers,
            Target::Profiles(vec![profile]),
            false,
            Trigger::Logon,
            name,
            Some(sid),
            true,
            None,
            None,
        );
    }

    /// The scheduler: boot trigger, then logon events and periodic checks.
    pub fn scheduler(&self, events: Receiver<Event>, force_boot: bool) {
        self.warn_unknown_providers();
        let config = self.load_config();
        let at_boot = force_boot || win::uptime_ms() < BOOT_WINDOW_MS;
        if config.triggers.on_boot && at_boot {
            self.auto_run(Trigger::Boot, &config);
        }
        self.start_interval_clock();
        loop {
            match events.recv_timeout(TICK) {
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Event::Logon(session)) => self.logon_run(session),
                Ok(Event::ConfigChanged) => log::info("configuration updated"),
                Err(RecvTimeoutError::Timeout) => self.periodic(),
            }
        }
    }

    /// The interval counts from the service start, as docs/configuration.md
    /// says: a restart (or a reboot after a long time off) must not start an
    /// extra clean right after the startup one.
    fn start_interval_clock(&self) {
        let mut state = self.state();
        state.last_interval_run = Some(now_unix());
        self.save_state(&state);
    }

    /// Said once at start (the config is read every minute): categories of
    /// config.toml that this version does not know are ignored.
    fn warn_unknown_providers(&self) {
        let Ok(text) = std::fs::read_to_string(&self.paths.config) else {
            return;
        };
        let unknown = Config::unknown_providers(&text);
        if !unknown.is_empty() {
            log::warn(&format!(
                "config.toml: unknown categories ignored in [providers]: {}",
                unknown.join(", ")
            ));
        }
    }

    /// Whether a clean for low space may start now. During a pause the wait
    /// between two of them does not start, so the clean comes at the first
    /// check after it.
    fn low_disk_due(&self, now: u64) -> bool {
        !self.is_paused()
            && self
                .state()
                .last_low_disk_run
                .is_none_or(|t| now.saturating_sub(t) >= LOW_DISK_COOLDOWN_SECS)
    }

    fn periodic(&self) {
        let config = self.load_config();
        let now = now_unix();
        if let Some(hours) = config.triggers.interval_hours {
            let last = self.state().last_interval_run.unwrap_or(now);
            if now.saturating_sub(last) >= u64::from(hours) * 3600 {
                {
                    let mut state = self.state();
                    state.last_interval_run = Some(now);
                    self.save_state(&state);
                }
                self.auto_run(Trigger::Schedule, &config);
            }
        }
        if let Some(threshold) = config.triggers.low_disk_free_percent {
            let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
            if let Some((free, total)) = fsx::free_space(&PathBuf::from(format!("{drive}\\")))
                && total > 0
                && free * 100 / total < u64::from(threshold)
                && self.low_disk_due(now)
            {
                log::warn(&format!(
                    "free space on {drive} below {threshold}%: clean started"
                ));
                {
                    let mut state = self.state();
                    state.last_low_disk_run = Some(now);
                    self.save_state(&state);
                }
                self.auto_run(Trigger::LowDisk, &config);
            }
        }
    }

    /// Answers one client request. Policy:
    /// - anyone may read status, configuration and history, and scan/clean
    ///   their own profile;
    /// - only elevated administrators change the configuration, pause, clean
    ///   system categories or other users' profiles.
    pub fn handle(
        &self,
        request: Request,
        caller: &Caller,
        sink: Option<ProgressSink>,
    ) -> Response {
        let denied = |what: &str| Response::Denied {
            message: t!(
                "{what} richiede un amministratore (esegui come amministratore)",
                "{what} needs an administrator (run as administrator)"
            ),
        };
        match request {
            Request::Status => {
                let busy = self.busy.try_lock().is_err();
                let state = self.state().clone();
                // A standard user sees the last run they may see.
                let last_run = match state.last_run {
                    Some(run) if caller.is_admin || run.is_for(&caller.sid, &caller.name) => {
                        Some(RunSummary { sid: None, ..run })
                    }
                    Some(_) => self.history(1, caller).pop(),
                    None => None,
                };
                Response::Status(Status {
                    version: env!("CARGO_PKG_VERSION").into(),
                    protocol: PROTOCOL_VERSION,
                    busy,
                    paused_until: state.paused_until.filter(|t| *t > now_unix()),
                    last_run,
                    config_path: self.paths.config.display().to_string(),
                    caller_is_admin: caller.is_admin,
                    caller: caller.name.clone(),
                })
            }
            Request::GetConfig => Response::Config {
                config: self.load_config(),
            },
            Request::SetConfig { config } => {
                if !caller.is_admin {
                    return denied(pick("Modificare le impostazioni", "Changing the settings"));
                }
                match config.save(&self.paths.config) {
                    Ok(()) => {
                        log::event(&format!("settings changed by {}", caller.name));
                        let _ = self.events.send(Event::ConfigChanged);
                        Response::Ok
                    }
                    Err(e) => Response::Error {
                        message: e.to_string(),
                    },
                }
            }
            Request::History { limit } => Response::History {
                runs: self.history(limit.clamp(1, 500), caller),
            },
            Request::Pause { hours } => {
                if !caller.is_admin {
                    return denied(pick(
                        "Sospendere le pulizie automatiche",
                        "Pausing automatic cleans",
                    ));
                }
                let hours = hours.clamp(1, 24 * 30);
                let mut state = self.state();
                state.paused_until = Some(now_unix() + u64::from(hours) * 3600);
                self.save_state(&state);
                let noun = plural(hours, "hour", "hours");
                log::event(&format!(
                    "automatic cleans paused for {hours} {noun} by {}",
                    caller.name
                ));
                Response::Ok
            }
            Request::Resume => {
                if !caller.is_admin {
                    return denied(pick(
                        "Riprendere le pulizie automatiche",
                        "Resuming automatic cleans",
                    ));
                }
                let mut state = self.state();
                state.paused_until = None;
                self.save_state(&state);
                Response::Ok
            }
            Request::Scan(run) => self.client_run(&run, caller, true, sink),
            Request::Clean(run) => self.client_run(&run, caller, false, sink),
            Request::Cancel => self.cancel_runs(caller),
            Request::RegistryClean { ids, categories } => {
                if !caller.is_admin {
                    return denied(pick(
                        "Pulire il registro di sistema (HKLM)",
                        "Cleaning the system registry (HKLM)",
                    ));
                }
                match onlyclean_registry::clean_selection(
                    Hive::Hklm,
                    &ids,
                    &categories,
                    &self.paths.backups,
                ) {
                    Ok(result) => {
                        log::event(&format!(
                            "HKLM registry cleaned by {}: {} {} removed, {} failed, backup {}",
                            caller.name,
                            result.removed.len(),
                            plural(result.removed.len(), "entry", "entries"),
                            result.failed.len(),
                            result.backup.as_deref().unwrap_or("-")
                        ));
                        Response::RegistryCleaned(result)
                    }
                    Err(e) => Response::Error {
                        message: t!(
                            "backup del registro non riuscito, nessuna modifica: {e}",
                            "registry backup failed, nothing changed: {e}"
                        ),
                    },
                }
            }
            // For everyone: the folder is readable by every user, and the tray
            // lists it directly.
            Request::RegistryBackups => Response::RegistryBackups {
                backups: onlyclean_registry::list_backups(&self.paths.backups)
                    .into_iter()
                    .filter(|b| b.hive == Hive::Hklm)
                    .collect(),
            },
            Request::RegistryRestore { name } => {
                if !caller.is_admin {
                    return denied(pick(
                        "Ripristinare il registro di sistema",
                        "Restoring the system registry",
                    ));
                }
                if !is_backup_name(&name) {
                    return Response::Error {
                        message: t!(
                            "nome di backup non valido: {name}",
                            "invalid backup name: {name}"
                        ),
                    };
                }
                let path = self.paths.backups.join(&name);
                // The service writes its backups as SYSTEM: a file owned by
                // anyone else was not written by it and is never restored.
                if self.hardened
                    && !win::owner_sid(&path)
                        .is_ok_and(|owner| TRUSTED_OWNERS.contains(&owner.as_str()))
                {
                    log::error(&format!(
                        "{}: not owned by SYSTEM or Administrators, restore refused",
                        path.display()
                    ));
                    return Response::Error {
                        message: t!(
                            "{name}: il file non è stato scritto dal servizio, ripristino rifiutato",
                            "{name}: the file was not written by the service, restore refused"
                        ),
                    };
                }
                match onlyclean_registry::restore(&path, Hive::Hklm) {
                    // The notes are about the user's PATH, never in HKLM.
                    Ok(onlyclean_registry::Restored { values, .. }) => {
                        log::event(&format!(
                            "HKLM registry restored from {name} ({})",
                            caller.name
                        ));
                        Response::RegistryRestored { values }
                    }
                    Err(e) => Response::Error {
                        message: t!("ripristino di {name}: {e}", "restoring {name}: {e}"),
                    },
                }
            }
        }
    }

    /// Stops the caller's own runs; an administrator also stops any clean,
    /// automatic ones included. Scans of other users are left alone.
    fn cancel_runs(&self, caller: &Caller) -> Response {
        let runs = self.runs();
        if runs.is_empty() {
            return Response::Error {
                message: pick(
                    "Nessuna analisi o pulizia in corso.",
                    "No scan or clean is running.",
                )
                .into(),
            };
        }
        let mut stopped = 0;
        for run in runs.iter() {
            if may_cancel(run.owner.as_deref(), run.dry_run, caller) {
                run.cancel.store(true, Ordering::SeqCst);
                stopped += 1;
            }
        }
        if stopped == 0 {
            return Response::Denied {
                message: pick(
                    "Annullare una pulizia avviata da altri richiede un amministratore \
                     (esegui come amministratore)",
                    "Cancelling a clean started by someone else needs an administrator \
                     (run as administrator)",
                )
                .into(),
            };
        }
        log::info(&format!("cancel requested by {}", caller.name));
        Response::Ok
    }

    fn client_run(
        &self,
        run: &RunRequest,
        caller: &Caller,
        dry_run: bool,
        sink: Option<ProgressSink>,
    ) -> Response {
        if run.all_users && !caller.is_admin {
            return Response::Denied {
                message: pick(
                    "Pulire tutti gli utenti richiede un amministratore (esegui come amministratore)",
                    "Cleaning every user needs an administrator (run as administrator)",
                )
                .into(),
            };
        }
        let config = self.load_config();
        let mut providers = match config.select_providers(run.level, &run.only) {
            Ok(p) => p,
            Err(message) => return Response::Error { message },
        };
        let mut notes = Vec::new();
        if !caller.is_admin && !dry_run {
            let skipped = keep_user_cleanable(&mut providers);
            if !skipped.is_empty() {
                notes.push(t!(
                    "Categorie di sistema saltate (richiedono un amministratore): {}.",
                    "System categories skipped (they need an administrator): {}.",
                    skipped.join(", ")
                ));
            }
        }
        let own_profile = all_profiles()
            .into_iter()
            .find(|p| p.sid.as_deref() == Some(caller.sid.as_str()));
        let (target, scope, scope_sid) = if run.all_users {
            (Target::AllUsers, ALL_USERS_SCOPE.to_string(), None)
        } else {
            let target = match own_profile {
                Some(p) => Target::Profiles(vec![p]),
                None => Target::SystemOnly,
            };
            (target, caller.name.clone(), Some(caller.sid.clone()))
        };
        let sink = sink.filter(|_| run.progress);
        match self.execute(
            &providers,
            target,
            dry_run,
            Trigger::Manual,
            scope,
            scope_sid,
            false,
            Some(caller.sid.clone()),
            sink,
        ) {
            None => Response::Busy,
            Some(mut report) => {
                if !caller.is_admin {
                    hide_system_paths(&mut report, &providers);
                }
                report.notes.extend(notes.into_iter().map(Msg::from));
                Response::Report(report)
            }
        }
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.events.send(Event::Stop);
    }
}

/// As the real service, before anything is read or written in the data
/// folder. A standard user may create `C:\ProgramData\OnlyClean` before the
/// install, and the owner of a folder can always change its permissions:
/// such a folder could hold links that make the service, as SYSTEM, write or
/// re-permission other files. So the data folder, logs\ and backups\ must be
/// plain folders (a link there stops the start), they are given to
/// Administrators with their DACLs, and a link or hard link among their
/// files is removed (only the link: its target is left alone, permissions
/// included). The folders are closed to users first, so no new link can come
/// in; then the files that were already there get their own permissions, as
/// those of a folder reach only the files made later.
fn harden_folders(paths: &Paths) -> std::io::Result<()> {
    let logs = paths.log.parent().expect("log has a parent");
    // Parent first: logs\ is created only inside a folder already checked.
    for (dir, sddl) in [
        (paths.dir.as_path(), DATA_DIR_SDDL),
        (logs, PRIVATE_DIR_SDDL),
    ] {
        std::fs::create_dir_all(dir)?;
        win::require_plain_dir(dir)?;
        win::set_protected_dacl(dir, sddl)?;
    }
    let mut folders = vec![
        (paths.dir.as_path(), PRIVATE_FILE_SDDL),
        (logs, PRIVATE_FILE_SDDL),
    ];
    match std::fs::symlink_metadata(&paths.backups) {
        Ok(_) => {
            win::require_plain_dir(&paths.backups)?;
            win::set_protected_dacl(&paths.backups, DATA_DIR_SDDL)?;
            // No owner here: a restore trusts a backup by its owner.
            folders.push((&paths.backups, CONFIG_FILE_SDDL));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    for (folder, file_sddl) in folders {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if !win::is_link(&path)? {
                // config.toml keeps its owner: see `App::new`.
                if path != paths.config
                    && path.is_file()
                    && let Err(error) = win::set_protected_dacl(&path, file_sddl)
                {
                    log::warn(&format!(
                        "{}: cannot reset its permissions: {error}",
                        path.display()
                    ));
                }
                continue;
            }
            log::error(&format!(
                "{}: a link or hard link in the data folder, removed",
                path.display()
            ));
            if std::fs::symlink_metadata(&path)?.is_dir() {
                std::fs::remove_dir(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

/// The last `limit` runs of history.jsonl `caller` may see, newest first:
/// an administrator sees every run, a standard user their own and those for
/// every user. SIDs are left out.
fn visible_runs(text: &str, limit: usize, caller: &Caller) -> Vec<RunSummary> {
    let mut runs: Vec<RunSummary> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<RunSummary>(l).ok())
        .filter(|r| caller.is_admin || r.is_for(&caller.sid, &caller.name))
        .map(|r| RunSummary { sid: None, ..r })
        .collect();
    let skip = runs.len().saturating_sub(limit);
    runs.drain(..skip);
    runs.reverse();
    runs
}

/// The last [`HISTORY_MAX_LINES`] lines of history.jsonl, once it has more
/// than [`HISTORY_TRIM_AT`]; `None` while it can stay as it is.
fn trimmed_history(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= HISTORY_TRIM_AT {
        return None;
    }
    Some(lines[lines.len() - HISTORY_MAX_LINES..].join("\n") + "\n")
}

/// A backup file name written by the service, never a path.
fn is_backup_name(name: &str) -> bool {
    name.starts_with("registro-hklm-")
        && name.ends_with(".reg")
        && !name.contains(['\\', '/', ':'])
        && !name.contains("..")
}

/// The client that started a run may stop it; an administrator may stop any
/// clean (automatic ones too), but not another user's scan.
fn may_cancel(owner: Option<&str>, dry_run: bool, caller: &Caller) -> bool {
    owner == Some(caller.sid.as_str()) || (caller.is_admin && !dry_run)
}

/// What a standard user may clean through the service: their own profile and
/// the fixed folders the administrator marked `allow_users`. Returns the
/// names of the categories removed.
fn keep_user_cleanable(providers: &mut Vec<ProviderDef>) -> Vec<String> {
    let skipped = providers
        .iter()
        .filter(|p| !p.standard_user_may_clean())
        .map(|p| p.name.clone())
        .collect();
    providers.retain(ProviderDef::standard_user_may_clean);
    skipped
}

/// The service.log lines of what each category of a clean did: one per
/// category that found something, then one naming those that found nothing,
/// so the log tells which category freed what (the Event Log has the totals).
fn category_lines(report: &Report) -> Vec<String> {
    let mut lines = Vec::new();
    let mut empty = Vec::new();
    for c in &report.categories {
        let name = onlyclean_core::category_name(&c.id, &c.name);
        if c.files == 0 && c.locked_files == 0 && c.error_count == 0 {
            empty.push(name);
            continue;
        }
        lines.push(format!(
            "{name}: freed {} in {} of {} {}, {} in use, {} {}",
            format_bytes(c.deleted_bytes),
            c.deleted_files,
            c.files,
            plural(c.files, "file", "files"),
            c.locked_files,
            c.error_count,
            plural(c.error_count, "error", "errors")
        ));
    }
    if !empty.is_empty() {
        lines.push(format!("nothing found: {}", empty.join(", ")));
    }
    lines
}

fn note_lines(report: &Report) -> Vec<String> {
    report.notes.iter().map(ToString::to_string).collect()
}

/// The folders the guard refused, for service.log only: the paths may name
/// other users.
fn refused_lines(report: &Report) -> Vec<String> {
    let mut lines = Vec::new();
    for c in &report.categories {
        let name = onlyclean_core::category_name(&c.id, &c.name);
        for reason in &c.refused {
            lines.push(format!("{name}: folder refused by the guard: {reason}"));
        }
    }
    lines
}

/// How many folders the guard refused, for the Event Log too: no paths.
fn refused_summary(report: &Report) -> Option<String> {
    let count: usize = report.categories.iter().map(|c| c.refused.len()).sum();
    (count > 0).then(|| {
        format!(
            "{count} {} refused by the guard: see service.log",
            plural(count, "folder", "folders")
        )
    })
}

/// The service.log lines for the errors of a clean: one per message kept in
/// the report (at most `MAX_ERRORS` per category), plus a count of those not
/// kept, so the logs say which files failed and why.
fn error_lines(report: &Report) -> Vec<String> {
    let mut lines = Vec::new();
    for c in report.categories.iter().filter(|c| c.error_count > 0) {
        let name = onlyclean_core::category_name(&c.id, &c.name);
        for e in &c.errors {
            lines.push(format!("{name}: error: {e}"));
        }
        let more = c.error_count.saturating_sub(c.errors.len() as u64);
        if more > 0 {
            let noun = plural(more, "error", "errors");
            lines.push(format!("{name}: {more} more {noun} not listed"));
        }
    }
    lines
}

/// Standard users see sizes for system categories, not other people's file
/// names (e.g. in C:\Windows\Temp).
fn hide_system_paths(report: &mut Report, providers: &[ProviderDef]) {
    for cat in &mut report.categories {
        let system = providers
            .iter()
            .any(|p| p.id == cat.id && p.scope == Scope::System);
        if system {
            cat.largest.clear();
            cat.errors.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use onlyclean_core::CustomRule;

    #[test]
    fn restore_takes_only_backup_names() {
        assert!(is_backup_name("registro-hklm-20261212-101500.reg"));
        assert!(!is_backup_name("registro-hkcu-20261212-101500.reg"));
        assert!(!is_backup_name(r"..\registro-hklm-x.reg"));
        assert!(!is_backup_name(r"C:\x\registro-hklm-x.reg"));
        assert!(!is_backup_name("registro-hklm-x/../../y.reg"));
        assert!(!is_backup_name("registro-hklm-x.txt"));
    }

    #[test]
    fn error_lines_name_each_message_and_the_rest() {
        let mut report = Report::default();
        let mut cat = onlyclean_core::CategoryReport {
            id: "custom-x".into(),
            name: "Cartella X".into(),
            ..Default::default()
        };
        for i in 0..onlyclean_core::report::MAX_ERRORS + 3 {
            cat.error(format!(r"C:\x\{i}.tmp: access denied"));
        }
        report.categories.push(cat);
        report.categories.push(onlyclean_core::CategoryReport {
            id: "clean".into(),
            ..Default::default()
        });
        let lines = error_lines(&report);
        assert_eq!(lines.len(), onlyclean_core::report::MAX_ERRORS + 1);
        assert!(lines[0].ends_with(r": error: C:\x\0.tmp: access denied"));
        assert!(
            lines
                .last()
                .unwrap()
                .ends_with(": 3 more errors not listed")
        );
        assert!(error_lines(&Report::default()).is_empty());
    }

    /// Logs in English while the client gets its own language, from the same
    /// report; the Event Log line has no path.
    #[test]
    fn logs_are_english_and_answers_in_the_language_of_the_client() {
        use onlyclean_i18n::{Lang, with_lang};
        let bad = onlyclean_core::CustomRule {
            name: "Regola".into(),
            path: std::env::temp_dir().display().to_string(),
            include: vec!["[".into()],
            ..Default::default()
        };
        // A folder that holds a profile is always refused.
        let users = onlyclean_core::CustomRule {
            name: "Utenti".into(),
            path: std::env::var("PUBLIC").unwrap(),
            ..Default::default()
        };
        let options = Options::new(true, Target::SystemOnly);
        let report = with_lang(Lang::It, || {
            onlyclean_engine::run(&[bad.to_provider(), users.to_provider()], &options)
        });

        let logged = en(|| [refused_lines(&report), error_lines(&report)].concat()).join("\n");
        assert!(logged.contains("protected folder"), "{logged}");
        assert!(logged.contains("invalid pattern"), "{logged}");
        assert!(!logged.contains("protetta"), "{logged}");
        let sent = with_lang(Lang::It, || serde_json::to_string(&report)).unwrap();
        assert!(sent.contains("cartella protetta"), "{sent}");
        assert!(sent.contains("schema non valido"), "{sent}");
        assert!(!sent.contains("protected folder"), "{sent}");

        assert_eq!(
            refused_summary(&report).as_deref(),
            Some("1 folder refused by the guard: see service.log")
        );
        assert_eq!(refused_summary(&Report::default()), None);
    }

    #[test]
    fn category_lines_say_what_each_category_freed() {
        let mut report = Report::default();
        report.categories.push(onlyclean_core::CategoryReport {
            id: "custom-bin".into(),
            name: "Cestino X".into(),
            files: 2,
            bytes: 2048,
            deleted_files: 2,
            deleted_bytes: 2048,
            ..Default::default()
        });
        report.categories.push(onlyclean_core::CategoryReport {
            id: "custom-a".into(),
            name: "A".into(),
            ..Default::default()
        });
        report.categories.push(onlyclean_core::CategoryReport {
            id: "custom-b".into(),
            name: "B".into(),
            ..Default::default()
        });
        let lines = category_lines(&report);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with("Cestino X: freed ")
                && lines[0].ends_with(" in 2 of 2 files, 0 in use, 0 errors"),
            "{lines:?}"
        );
        assert_eq!(lines[1], "nothing found: A, B");
        assert!(category_lines(&Report::default()).is_empty());
    }

    #[test]
    fn history_keeps_the_last_500_runs() {
        let text = |n: usize| (1..=n).map(|i| format!("{i}\n")).collect::<String>();
        assert_eq!(trimmed_history(&text(HISTORY_MAX_LINES)), None);
        assert_eq!(trimmed_history(&text(HISTORY_TRIM_AT)), None);
        let kept = trimmed_history(&text(HISTORY_TRIM_AT + 1)).unwrap();
        let lines: Vec<&str> = kept.lines().collect();
        assert_eq!(lines.len(), HISTORY_MAX_LINES);
        assert_eq!(lines.first(), Some(&"52"));
        assert_eq!(lines.last(), Some(&"551"));
        assert!(kept.ends_with('\n'));
    }

    #[test]
    fn standard_users_see_their_own_runs_and_every_user_ones() {
        let line = |started: u64, scope: &str, sid: Option<&str>| {
            let mut r = RunSummary::from_report(
                &Report::default(),
                started,
                0,
                Trigger::Manual,
                scope.into(),
            );
            r.sid = sid.map(Into::into);
            serde_json::to_string(&r).unwrap() + "\n"
        };
        let text = [
            line(1, "anna", None), // older line: by name
            line(2, "bruno", None),
            line(3, ALL_USERS_SCOPE, None), // automatic
            line(4, "anna", Some("S-1-5-21-1")),
            line(5, "bruno", Some("S-1-5-21-2")),
            line(6, "anna", Some("S-1-5-21-9")), // another "anna"
            line(7, ALL_USERS_SCOPE, Some("S-1-5-21-3")), // a user's name
        ]
        .concat();
        let anna = Caller {
            sid: "S-1-5-21-1".into(),
            name: "anna".into(),
            is_admin: false,
        };
        let started = |runs: Vec<RunSummary>| runs.iter().map(|r| r.started).collect::<Vec<_>>();
        assert_eq!(started(visible_runs(&text, 100, &anna)), [4, 3, 1]);
        assert_eq!(started(visible_runs(&text, 2, &anna)), [4, 3]);
        let admin = Caller {
            is_admin: true,
            ..anna
        };
        let all = visible_runs(&text, 100, &admin);
        assert_eq!(started(all.clone()), [7, 6, 5, 4, 3, 2, 1]);
        // SIDs never leave the service.
        assert!(all.iter().all(|r| r.sid.is_none()));
        assert!(!serde_json::to_string(&all).unwrap().contains("S-1-5-21"));
    }

    #[test]
    fn everyone_lists_registry_backups_only_administrators_restore() {
        let dir = std::env::temp_dir().join(format!("onlyclean-backups-{}", std::process::id()));
        let paths = Paths::new(dir.clone());
        std::fs::create_dir_all(&paths.backups).unwrap();
        let name = "registro-hklm-20261212-101500.reg";
        for file in [name, "registro-hkcu-20261212-101500.reg"] {
            std::fs::write(
                paths.backups.join(file),
                "Windows Registry Editor Version 5.00\r\n",
            )
            .unwrap();
        }
        let (tx, _rx) = std::sync::mpsc::channel();
        let app = App::new(paths, false, tx).unwrap();
        let user = Caller {
            sid: "S-1-5-21-1".into(),
            name: "u".into(),
            is_admin: false,
        };
        match app.handle(Request::RegistryBackups, &user, None) {
            Response::RegistryBackups { backups } => {
                let names: Vec<&str> = backups.iter().map(|b| b.name.as_str()).collect();
                assert_eq!(names, [name]);
            }
            other => panic!("{other:?}"),
        }
        let restore = Request::RegistryRestore { name: name.into() };
        assert!(matches!(
            app.handle(restore, &user, None),
            Response::Denied { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tray_restart_once_per_install() {
        let dir = std::env::temp_dir().join(format!("onlyclean-tray-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let new_app = || {
            let (tx, _rx) = std::sync::mpsc::channel();
            App::new(Paths::new(dir.clone()), false, tx).unwrap()
        };
        // State from an older version, without the field: due.
        std::fs::write(dir.join("state.json"), br#"{"paused_until":null}"#).unwrap();
        let app = new_app();
        assert!(app.tray_restart_due("{A}"));
        app.mark_tray_restarted("{A}");
        assert!(!app.tray_restart_due("{A}"));
        // A service restart (or reboot) with the same package: not due.
        assert!(!new_app().tray_restart_due("{A}"));
        // Another package (a rebuild or a new version): due again.
        assert!(new_app().tray_restart_due("{B}"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only an elevated administrator may give files to Administrators, so
    /// this runs in CI and is skipped in an ordinary prompt.
    #[test]
    fn files_made_before_the_install_become_private() {
        if !onlyclean_engine::fsx::is_elevated() {
            assert!(std::env::var_os("CI").is_none(), "CI runs elevated");
            return;
        }
        let dir = std::env::temp_dir().join(format!("onlyclean-private-{}", std::process::id()));
        let paths = Paths::new(dir.clone());
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        let files = [
            dir.join("logs").join("service.log"),
            dir.join("logs").join("service.log.1"),
            dir.join("state.json"),
            dir.join("history.jsonl"),
        ];
        for file in &files {
            std::fs::write(file, b"{}").unwrap();
            win::set_protected_dacl(file, "D:PAI(A;;FA;;;WD)").unwrap();
        }
        let (tx, _rx) = std::sync::mpsc::channel();
        App::new(paths, true, tx).unwrap();
        for file in &files {
            let dacl = win::dacl_sddl(file);
            assert!(
                dacl.starts_with("D:P") && dacl.ends_with("(A;;FA;;;SY)(A;;FA;;;BA)"),
                "{}: {dacl}",
                file.display()
            );
            assert_eq!(dacl.matches('(').count(), 2, "{dacl}");
            let owner = win::owner_sid(file).unwrap();
            assert_eq!(owner, "S-1-5-32-544", "{}", file.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Elevated only, like the test above.
    #[test]
    fn a_planted_hard_link_goes_and_its_target_stays_as_it_was() {
        if !onlyclean_engine::fsx::is_elevated() {
            assert!(std::env::var_os("CI").is_none(), "CI runs elevated");
            return;
        }
        let base = std::env::temp_dir().join(format!("onlyclean-planted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let paths = Paths::new(base.join("data"));
        std::fs::create_dir_all(paths.dir.join("logs")).unwrap();
        std::fs::create_dir_all(&paths.backups).unwrap();
        let target = base.join("target.txt");
        std::fs::write(&target, b"untouched").unwrap();
        let links = [
            paths.dir.join("link.txt"),
            paths.dir.join("logs").join("link.txt"),
            paths.backups.join("link.txt"),
        ];
        for link in &links {
            std::fs::hard_link(&target, link).unwrap();
        }
        let backup = paths.backups.join("registro-hklm-1.reg");
        std::fs::write(&backup, b"x").unwrap();
        win::set_protected_dacl(&backup, "D:PAI(A;;FA;;;WD)").unwrap();
        let before = (win::dacl_sddl(&target), win::owner_sid(&target).unwrap());

        let (tx, _rx) = std::sync::mpsc::channel();
        App::new(paths, true, tx).unwrap();
        for link in &links {
            assert!(!link.exists(), "{}", link.display());
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        let after = (win::dacl_sddl(&target), win::owner_sid(&target).unwrap());
        assert_eq!(after, before);
        let dacl = win::dacl_sddl(&backup);
        assert!(
            !dacl.contains(";WD)") && dacl.contains("FR;;;BU)"),
            "{dacl}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn interval_counts_from_the_service_start() {
        let dir =
            std::env::temp_dir().join(format!("onlyclean-interval-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Last interval run long ago (the PC was off for days).
        std::fs::write(dir.join("state.json"), br#"{"last_interval_run":1000}"#).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let app = App::new(Paths::new(dir.clone()), false, tx).unwrap();
        let before = now_unix();
        app.start_interval_clock();
        let last = app.state().last_interval_run.unwrap();
        assert!(last >= before, "clock not restarted: {last}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pause_does_not_use_up_the_low_disk_wait() {
        let dir =
            std::env::temp_dir().join(format!("onlyclean-low-disk-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The highest threshold: practically always below it. Nothing is
        // cleaned here, as the checks run only while paused.
        std::fs::write(
            dir.join("config.toml"),
            "level = \"light\"\n[triggers]\nlow_disk_free_percent = 90\n",
        )
        .unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let app = App::new(Paths::new(dir.clone()), false, tx).unwrap();
        let now = now_unix();
        app.state().paused_until = Some(now + 3600);
        app.periodic();
        assert_eq!(app.state().last_low_disk_run, None);
        assert!(!app.low_disk_due(now));

        app.state().paused_until = None;
        assert!(app.low_disk_due(now), "at the first check after the pause");
        app.state().last_low_disk_run = Some(now);
        assert!(!app.low_disk_due(now + LOW_DISK_COOLDOWN_SECS - 1));
        assert!(app.low_disk_due(now + LOW_DISK_COOLDOWN_SECS));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn who_may_cancel() {
        let user = Caller {
            sid: "S-1-5-21-1".into(),
            name: "u".into(),
            is_admin: false,
        };
        let admin = Caller {
            sid: "S-1-5-21-2".into(),
            name: "a".into(),
            is_admin: true,
        };
        // Own runs, scan or clean.
        assert!(may_cancel(Some("S-1-5-21-1"), false, &user));
        assert!(may_cancel(Some("S-1-5-21-1"), true, &user));
        // Someone else's clean or an automatic one: administrators only.
        assert!(!may_cancel(Some("S-1-5-21-2"), false, &user));
        assert!(!may_cancel(None, false, &user));
        assert!(may_cancel(None, false, &admin));
        assert!(may_cancel(Some("S-1-5-21-1"), false, &admin));
        // Another user's scan is theirs, even for an administrator.
        assert!(!may_cancel(Some("S-1-5-21-1"), true, &admin));
    }

    #[test]
    fn standard_users_keep_profile_and_allowed_folders() {
        let rule = |name: &str, path: &str, allow_users| {
            CustomRule {
                name: name.into(),
                path: path.into(),
                allow_users,
                ..CustomRule::default()
            }
            .to_provider()
        };
        let mut providers = onlyclean_core::builtin_providers();
        providers.push(rule("Log app", r"C:\AppLogs", true));
        providers.push(rule("Solo admin", r"C:\Private", false));
        let skipped = keep_user_cleanable(&mut providers);
        let ids: Vec<&str> = providers.iter().map(|p| p.id.as_str()).collect();
        assert!(ids.contains(&"user_temp"));
        assert!(ids.contains(&"custom:log_app"));
        assert!(!ids.contains(&"custom:solo_admin"));
        assert!(!ids.contains(&"windows_temp"));
        assert!(skipped.contains(&"Solo admin".to_string()));
    }
}
