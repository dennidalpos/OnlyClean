//! Service logic: configuration, triggers, request handling and history.

use crate::log;
use crate::win::{self, Caller};
use onlyclean_core::report::format_bytes;
use onlyclean_core::{Config, ProviderDef, Report, Scope};
use onlyclean_engine::context::all_profiles;
use onlyclean_engine::{Options, Target, fsx};
use onlyclean_ipc::{
    PROTOCOL_VERSION, Request, Response, RunRequest, RunSummary, Status, Trigger, now_unix,
};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Data folder: SYSTEM and Administrators full control, Users read only.
pub const DATA_DIR_SDDL: &str = "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
/// Owners trusted for config.toml: SYSTEM, Administrators, TrustedInstaller.
const TRUSTED_OWNERS: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

const TICK: Duration = Duration::from_secs(60);
const BOOT_WINDOW_MS: u64 = 15 * 60 * 1000;
const LOW_DISK_COOLDOWN_SECS: u64 = 6 * 3600;
const HISTORY_MAX_LINES: usize = 500;

#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub history: PathBuf,
    pub log: PathBuf,
}

impl Paths {
    pub fn new(dir: PathBuf) -> Paths {
        Paths {
            config: dir.join("config.toml"),
            state: dir.join("state.json"),
            history: dir.join("history.jsonl"),
            log: dir.join("logs").join("service.log"),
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
}

pub enum Event {
    Stop,
    Logon(u32),
    ConfigChanged,
}

pub struct App {
    pub paths: Paths,
    /// Running as the real service: data folder hardened, owners checked.
    hardened: bool,
    busy: Mutex<()>,
    pub cancel: Arc<AtomicBool>,
    state: Mutex<State>,
    events: Sender<Event>,
}

impl App {
    pub fn new(paths: Paths, hardened: bool, events: Sender<Event>) -> std::io::Result<App> {
        std::fs::create_dir_all(paths.log.parent().expect("log has a parent"))?;
        if hardened {
            win::set_protected_dacl(&paths.dir, DATA_DIR_SDDL)?;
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
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save_state(&self, state: &State) {
        if let Ok(bytes) = serde_json::to_vec_pretty(state) {
            let tmp = self.paths.state.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes)
                .and_then(|()| std::fs::rename(&tmp, &self.paths.state))
                .is_err()
            {
                log::warn("impossibile salvare lo stato del servizio");
            }
        }
    }

    /// The configuration, or the defaults when it is missing, invalid or
    /// written by someone who is not an administrator.
    pub fn load_config(&self) -> Config {
        if self.hardened && self.paths.config.exists() {
            match win::owner_sid(&self.paths.config) {
                Ok(owner) if TRUSTED_OWNERS.contains(&owner.as_str()) => {}
                Ok(owner) => {
                    log::error(&format!(
                        "{} appartiene a {owner}, non a un amministratore: ignorato, uso le impostazioni predefinite",
                        self.paths.config.display()
                    ));
                    return onlyclean_engine::machine_defaults();
                }
                Err(e) => log::warn(&format!("proprietario di config.toml: {e}")),
            }
        }
        match onlyclean_engine::load_config(&self.paths.config) {
            Ok(c) => c,
            Err(e) => {
                log::error(&format!("{e}: uso le impostazioni predefinite"));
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
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{line}");
        }
        // Trim now and then so the file never grows without bound.
        if let Ok(text) = std::fs::read_to_string(path) {
            let lines: Vec<&str> = text.lines().collect();
            if lines.len() > HISTORY_MAX_LINES {
                let keep = lines[lines.len() - HISTORY_MAX_LINES / 2..].join("\n") + "\n";
                let _ = std::fs::write(path, keep);
            }
        }
    }

    pub fn history(&self, limit: usize) -> Vec<RunSummary> {
        let text = std::fs::read_to_string(&self.paths.history).unwrap_or_default();
        let mut runs: Vec<RunSummary> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let skip = runs.len().saturating_sub(limit);
        runs.drain(..skip);
        runs.reverse();
        runs
    }

    /// Runs the engine and records the result. Cleans are serialized: a
    /// manual clean while another runs gets `None` (busy).
    fn execute(
        &self,
        providers: &[ProviderDef],
        target: Target,
        dry_run: bool,
        trigger: Trigger,
        scope: String,
        wait: bool,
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
        let options = Options {
            dry_run,
            target,
            schedule_locked_on_reboot: config.schedule_locked_on_reboot,
            cancel: Some(Arc::clone(&self.cancel)),
        };
        let report = onlyclean_engine::run(providers, &options);
        if !dry_run {
            let summary = RunSummary::from_report(
                &report,
                started,
                clock.elapsed().as_millis() as u64,
                trigger,
                scope.clone(),
            );
            log::event(&format!(
                "Pulizia {} ({scope}): liberati {} in {} file, {} in uso, {} errori, {:.1} s",
                trigger.label(),
                format_bytes(summary.deleted_bytes),
                summary.deleted_files,
                summary.locked_files,
                summary.errors,
                summary.duration_ms as f64 / 1000.0
            ));
            for c in report.categories.iter().filter(|c| !c.refused.is_empty()) {
                log::warn(&format!(
                    "{}: cartelle rifiutate dalla protezione: {}",
                    c.name,
                    c.refused.join("; ")
                ));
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
            log::info(&format!("pulizia {} saltata: in pausa", trigger.label()));
            return;
        }
        let providers = config.active_providers();
        self.execute(
            &providers,
            Target::AllUsers,
            false,
            trigger,
            "tutti gli utenti".into(),
            true,
        );
    }

    fn logon_run(&self, session_id: u32) {
        let config = self.load_config();
        if !config.triggers.on_logon || self.is_paused() {
            return;
        }
        let Some((sid, name)) = win::session_user(session_id) else {
            return log::warn(&format!(
                "utente della sessione {session_id} non determinabile"
            ));
        };
        let Some(profile) = all_profiles()
            .into_iter()
            .find(|p| p.sid.as_deref() == Some(sid.as_str()))
        else {
            return log::warn(&format!("profilo di {name} non trovato"));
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
            true,
        );
    }

    /// The scheduler: boot trigger, then logon events and periodic checks.
    pub fn scheduler(&self, events: Receiver<Event>, force_boot: bool) {
        let config = self.load_config();
        let at_boot = force_boot || win::uptime_ms() < BOOT_WINDOW_MS;
        if config.triggers.on_boot && at_boot {
            self.auto_run(Trigger::Boot, &config);
        }
        {
            // The interval counts from now, so a restart of the service
            // does not trigger an immediate extra run.
            let mut state = self.state();
            if state.last_interval_run.is_none() {
                state.last_interval_run = Some(now_unix());
                self.save_state(&state);
            }
        }
        loop {
            match events.recv_timeout(TICK) {
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Event::Logon(session)) => self.logon_run(session),
                Ok(Event::ConfigChanged) => log::info("configurazione aggiornata"),
                Err(RecvTimeoutError::Timeout) => self.periodic(),
            }
        }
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
            {
                let recent = self
                    .state()
                    .last_low_disk_run
                    .is_some_and(|t| now.saturating_sub(t) < LOW_DISK_COOLDOWN_SECS);
                if !recent {
                    log::warn(&format!(
                        "spazio libero su {drive} sotto il {threshold}%: pulizia avviata"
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
    }

    /// Answers one client request. Policy:
    /// - anyone may read status, configuration and history, and scan/clean
    ///   their own profile;
    /// - only elevated administrators change the configuration, pause, clean
    ///   system categories or other users' profiles.
    pub fn handle(&self, request: Request, caller: &Caller) -> Response {
        let denied = |what: &str| Response::Denied {
            message: format!("{what} richiede un amministratore (esegui come amministratore)"),
        };
        match request {
            Request::Status => {
                let busy = self.busy.try_lock().is_err();
                let state = self.state().clone();
                Response::Status(Status {
                    version: env!("CARGO_PKG_VERSION").into(),
                    protocol: PROTOCOL_VERSION,
                    busy,
                    paused_until: state.paused_until.filter(|t| *t > now_unix()),
                    last_run: state.last_run,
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
                    return denied("Modificare le impostazioni");
                }
                match config.save(&self.paths.config) {
                    Ok(()) => {
                        log::event(&format!("impostazioni modificate da {}", caller.name));
                        let _ = self.events.send(Event::ConfigChanged);
                        Response::Ok
                    }
                    Err(e) => Response::Error {
                        message: e.to_string(),
                    },
                }
            }
            Request::History { limit } => Response::History {
                runs: self.history(limit.clamp(1, 500)),
            },
            Request::Pause { hours } => {
                if !caller.is_admin {
                    return denied("Sospendere le pulizie automatiche");
                }
                let mut state = self.state();
                state.paused_until = Some(now_unix() + u64::from(hours.clamp(1, 24 * 30)) * 3600);
                self.save_state(&state);
                log::event(&format!(
                    "pulizie automatiche sospese per {hours} ore da {}",
                    caller.name
                ));
                Response::Ok
            }
            Request::Resume => {
                if !caller.is_admin {
                    return denied("Riprendere le pulizie automatiche");
                }
                let mut state = self.state();
                state.paused_until = None;
                self.save_state(&state);
                Response::Ok
            }
            Request::Scan(run) => self.client_run(&run, caller, true),
            Request::Clean(run) => self.client_run(&run, caller, false),
        }
    }

    fn client_run(&self, run: &RunRequest, caller: &Caller, dry_run: bool) -> Response {
        if run.all_users && !caller.is_admin {
            return Response::Denied {
                message: "Pulire tutti gli utenti richiede un amministratore (esegui come amministratore)".into(),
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
                notes.push(format!(
                    "Categorie di sistema saltate (richiedono un amministratore): {}.",
                    skipped.join(", ")
                ));
            }
        }
        let own_profile = all_profiles()
            .into_iter()
            .find(|p| p.sid.as_deref() == Some(caller.sid.as_str()));
        let (target, scope) = if run.all_users {
            (Target::AllUsers, "tutti gli utenti".to_string())
        } else {
            match own_profile {
                Some(p) => (Target::Profiles(vec![p]), caller.name.clone()),
                None => (Target::SystemOnly, caller.name.clone()),
            }
        };
        match self.execute(&providers, target, dry_run, Trigger::Manual, scope, false) {
            None => Response::Busy,
            Some(mut report) => {
                if !caller.is_admin {
                    hide_system_paths(&mut report, &providers);
                }
                report.notes.extend(notes);
                Response::Report(report)
            }
        }
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.events.send(Event::Stop);
    }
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
