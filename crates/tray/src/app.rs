//! Glue between the Slint UI and the service. All UI state lives on the UI
//! thread (thread-local `APP`); pipe calls and rule tests run on worker
//! threads and hand their result back with `slint::invoke_from_event_loop`.

use crate::win;
use crate::{Fact, MainWindow, ProviderRow, RegRow, TrayIcon};
use onlyclean_core::report::format_bytes;
use onlyclean_core::{
    Action, CategoryReport, Config, CustomRule, Hive, Level, Progress, ProviderDef, RegBackup,
    RegCategory, RegCleanResult, RegEntry, Report, Scope, builtin_providers, is_per_user_template,
};
use onlyclean_engine::{Options, Target, fsx};
use onlyclean_i18n::{pick, plural, t};
use onlyclean_ipc::{
    IpcError, PROTOCOL_VERSION, Request, Response, RunRequest, RunSummary, Status,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, StandardListViewItem, VecModel};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// Index of the Preview page in ui/main.slint (Page.preview).
const PREVIEW_TAB: i32 = 1;

struct App {
    win: MainWindow,
    tray: TrayIcon,
    /// Configuration as the service has it.
    saved: Config,
    /// Configuration being edited in the window.
    work: Config,
    status: Option<Status>,
    /// Start time of the last run already seen, to notify new ones.
    last_seen_run: Option<u64>,
    first_status: bool,
    report: Option<Report>,
    /// What the last scan looked at: a clean can be confirmed only while it
    /// would clean the same.
    scanned: Option<Vec<ProviderDef>>,
    reg_entries: Vec<RegEntry>,
    reg_backups: Vec<RegBackup>,
    jobs: u32,
    refreshing: bool,
    /// Free and total bytes of the system drive at the last refresh.
    disk: Option<(u64, u64)>,
    /// "Save" in the close prompt: hide the window once the save succeeds.
    close_after_save: bool,
    /// Column order picked in Preview and History; None = the default.
    preview_sort: Option<SortBy>,
    history_sort: Option<SortBy>,
    /// History as the service sent it (newest first).
    history: Vec<RunSummary>,
    /// This process is the elevated settings window ("Unlock settings"):
    /// no tray icon, and closing the window ends it.
    admin_window: bool,
    /// Pending settings carried from the window that asked for the unlock,
    /// put in `work` once the service sent its configuration.
    carried: Option<Config>,
}

/// How this process runs.
pub enum Mode {
    /// The per-user tray icon, with its window on request.
    Tray {
        open_window: bool,
        open_event: usize,
    },
    /// Only the settings window, elevated, opened on `page`.
    AdminWindow { page: i32, work: Option<Config> },
}

/// A click on a table header: the column shown and the direction.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SortBy {
    column: usize,
    ascending: bool,
}

/// What a column sorts on: numbers as numbers, not as formatted text.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SortKey {
    Num(u64),
    Text(String),
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app; if it is already borrowed (a callback fired while
/// we update the UI), retries from the event loop.
fn with_app(f: impl FnOnce(&mut App) + 'static) {
    let pending = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                f(app);
            }
            None
        }
        Err(_) => Some(f),
    });
    if let Some(f) = pending {
        slint::Timer::single_shot(Duration::ZERO, move || with_app(f));
    }
}

/// Runs `work` on a worker thread, then `done` on the UI thread.
fn spawn<T: Send + 'static>(
    app: &mut App,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut App, T) + Send + 'static,
) {
    app.jobs += 1;
    app.win.set_working(true);
    std::thread::spawn(move || {
        let result = work();
        let _ = slint::invoke_from_event_loop(move || {
            with_app(move |app| {
                app.jobs -= 1;
                app.win.set_working(app.jobs > 0);
                done(app, result);
            });
        });
    });
}

fn icon_image(size: u32) -> slint::Image {
    let rgba = crate::icon_art::icon_rgba(size);
    let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, size, size);
    slint::Image::from_rgba8(buffer)
}

/// Makes `lang` current for code-side strings and for the Slint UI, whose
/// source strings are Italian ("" = no translation) with English bundled.
pub fn apply_lang(lang: onlyclean_i18n::Lang) {
    onlyclean_i18n::set_current(lang);
    let code = match lang {
        onlyclean_i18n::Lang::It => "",
        onlyclean_i18n::Lang::En => "en",
    };
    let _ = slint::select_bundled_translation(code);
}

pub fn run(mode: Mode) -> Result<(), slint::PlatformError> {
    let admin_window = matches!(mode, Mode::AdminWindow { .. });
    let win = MainWindow::new()?;
    // Screenshots and tests in a fixed theme, whatever the Windows one.
    #[cfg(debug_assertions)]
    match std::env::var("ONLYCLEAN_COLOR_SCHEME").as_deref() {
        Ok("light") => win.set_forced_color_scheme(1),
        Ok("dark") => win.set_forced_color_scheme(2),
        _ => {}
    }
    let tray = TrayIcon::new()?;
    apply_lang(onlyclean_i18n::init_user());
    tray.set_image(icon_image(32));
    win.set_app_icon(icon_image(64));
    if let Some((rgba, side)) = win::shield_icon() {
        let buffer =
            slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, side, side);
        win.set_shield(slint::Image::from_rgba8(buffer));
    }
    win.set_version(env!("CARGO_PKG_VERSION").into());
    let pref = onlyclean_i18n::user_pref();
    win.set_language(
        onlyclean_i18n::Pref::ALL
            .iter()
            .position(|p| *p == pref)
            .unwrap_or(0) as i32,
    );
    win.set_message(pick("Connessione al servizio...", "Connecting to the service...").into());

    connect_tray(&tray);
    connect_window(&win, admin_window);

    let carried = match &mode {
        Mode::AdminWindow { page, work } => {
            win.set_current_tab((*page).clamp(0, 8));
            work.clone()
        }
        Mode::Tray { .. } => None,
    };
    APP.with(|cell| {
        *cell.borrow_mut() = Some(App {
            win: win.clone_strong(),
            tray: tray.clone_strong(),
            saved: Config::default(),
            work: Config::default(),
            status: None,
            last_seen_run: None,
            first_status: true,
            report: None,
            scanned: None,
            reg_entries: Vec::new(),
            reg_backups: Vec::new(),
            jobs: 0,
            refreshing: false,
            disk: None,
            close_after_save: false,
            preview_sort: None,
            history_sort: None,
            history: Vec::new(),
            admin_window,
            carried,
        })
    });
    with_app(|app| {
        app.push_config();
        app.refresh();
    });

    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, REFRESH_EVERY, || {
        with_app(App::refresh)
    });

    match mode {
        Mode::Tray {
            open_window,
            open_event,
        } => {
            // Another launch (Start menu) asks this one to open its window.
            std::thread::spawn(move || {
                while win::wait_open_request(open_event) {
                    let _ = slint::invoke_from_event_loop(|| with_app(App::open));
                }
            });
            tray.show()?;
            if open_window {
                with_app(App::open);
            }
        }
        // The tray icon of this user keeps running unprivileged; this
        // process only shows the window.
        Mode::AdminWindow { .. } => with_app(App::open),
    }
    slint::run_event_loop_until_quit()
}

fn connect_tray(tray: &TrayIcon) {
    tray.on_open(|| with_app(App::open));
    // Never cleans straight away: scans on Preview and waits for the
    // confirmation button there.
    tray.on_clean_now(|| {
        with_app(|app| {
            app.open();
            app.win.set_current_tab(PREVIEW_TAB);
            app.win.set_clean_confirm(true);
            app.run_scan();
        })
    });
    tray.on_scan(|| {
        with_app(|app| {
            app.open();
            app.win.set_current_tab(PREVIEW_TAB);
            app.run_scan();
        })
    });
    tray.on_pause(|| with_app(|app| app.admin_request(Request::Pause { hours: 24 })));
    tray.on_resume(|| with_app(|app| app.admin_request(Request::Resume)));
    tray.on_cancel(|| with_app(App::cancel_any));
    tray.on_quit(|| {
        let _ = slint::quit_event_loop();
    });
}

fn connect_window(win: &MainWindow, admin_window: bool) {
    win.on_refresh(|| with_app(App::refresh));
    win.on_unlock(|| with_app(App::unlock));
    win.on_scan(|| with_app(|app| app.run_scan()));
    win.on_clean(|| with_app(|app| app.run_clean()));
    win.on_cancel_run(|| with_app(App::cancel_own));
    win.on_cancel_other(|| with_app(|app| app.admin_request(Request::Cancel)));
    win.on_pause(|h| {
        with_app(move |app| {
            app.admin_request(Request::Pause {
                hours: h.max(1) as u32,
            })
        })
    });
    win.on_resume(|| with_app(|app| app.admin_request(Request::Resume)));
    win.on_save(|| with_app(App::save));
    // Closing with unsaved settings asks first; otherwise the window just
    // hides and the tray keeps running (the elevated window ends instead).
    let weak = win.as_weak();
    win.window()
        .on_close_requested(move || match weak.upgrade() {
            Some(w) if w.get_dirty() => {
                w.set_close_prompt(true);
                slint::CloseRequestResponse::KeepWindowShown
            }
            _ => {
                if admin_window {
                    let _ = slint::quit_event_loop();
                }
                slint::CloseRequestResponse::HideWindow
            }
        });
    win.on_close_save(|| {
        with_app(|app| {
            app.close_after_save = true;
            app.save();
        })
    });
    win.on_close_discard(|| {
        with_app(|app| {
            app.drop_changes();
            app.say("", false);
            app.win.set_close_prompt(false);
            app.close_window();
        })
    });
    win.on_revert(|| {
        with_app(|app| {
            app.drop_changes();
            app.say(pick("Modifiche annullate.", "Changes discarded."), false);
        })
    });
    win.on_level_changed(|i| {
        with_app(move |app| {
            app.work.level = Level::ALL[i.clamp(0, 2) as usize];
            app.push_config();
        })
    });
    win.on_provider_toggled(|i, on| {
        with_app(move |app| {
            let Some(row) = app.win.get_providers().row_data(i as usize) else {
                return;
            };
            let id = row.id.to_string();
            // Back to "follow the level" when the box matches the level again.
            let mut probe = app.work.clone();
            probe.providers.remove(&id);
            let by_level = builtin_providers()
                .iter()
                .find(|p| p.id == id)
                .is_some_and(|p| probe.is_enabled(p));
            if by_level == on {
                app.work.providers.remove(&id);
            } else {
                app.work.providers.insert(id, on);
            }
            app.push_config();
        })
    });
    win.on_reset_providers(|| {
        with_app(|app| {
            // System categories stay as they are for a standard user, who
            // cannot change them one by one either.
            if app.is_admin() {
                app.work.providers.clear();
            } else {
                app.work.providers.retain(|id, _| {
                    builtin_providers()
                        .iter()
                        .any(|p| p.id == *id && p.scope == Scope::System)
                });
            }
            app.push_config();
        })
    });
    win.on_schedule_edited(|| with_app(App::read_schedule));
    win.on_select_rule(|i| with_app(move |app| app.select_rule(i)));
    win.on_new_rule(|| with_app(|app| app.select_rule(-1)));
    win.on_apply_rule(|| with_app(App::apply_rule));
    win.on_delete_rule(|| with_app(App::delete_rule));
    win.on_path_edited(|path| {
        with_app(move |app| {
            app.win.set_edit_path_note(SharedString::new());
            app.win.set_edit_is_system(!is_per_user_template(&path));
        })
    });
    // The dialog is modal and runs its own message loop: shown outside
    // with_app so callbacks firing meanwhile can still reach the app.
    win.on_browse_folder(|| {
        let picked = crate::folder::pick_folder();
        with_app(move |app| app.folder_picked(picked));
    });
    win.on_test_rule(|| with_app(App::test_rule));
    win.on_select_category(|i| with_app(move |app| app.show_largest(i)));
    win.on_preview_sort(|column, ascending| {
        with_app(move |app| {
            app.preview_sort = sort_by(column, ascending);
            // The selected category stays selected in its new row.
            let selected = usize::try_from(app.win.get_preview_selected())
                .ok()
                .and_then(|i| app.report.as_ref()?.categories.get(i))
                .map(|c| c.id.clone());
            if let Some(report) = app.report.clone() {
                app.show_report(report, selected.as_deref());
            }
        })
    });
    win.on_history_sort(|column, ascending| {
        with_app(move |app| {
            app.history_sort = sort_by(column, ascending);
            app.push_history();
        })
    });
    win.on_reg_scan(|| with_app(App::reg_scan));
    win.on_reg_toggled(|i, on| with_app(move |app| app.reg_toggle(i, on)));
    win.on_reg_select_all(|on| with_app(move |app| app.reg_select_all(on)));
    win.on_reg_clean(|| with_app(App::reg_clean));
    win.on_reg_confirm_cancel(|| with_app(|app| app.win.set_reg_confirm(false)));
    win.on_reg_restore(|i| with_app(move |app| app.reg_restore(i)));
    win.on_language_changed(|i| with_app(move |app| app.change_language(i)));
}

fn items(texts: impl IntoIterator<Item = String>) -> ModelRc<StandardListViewItem> {
    let v: Vec<StandardListViewItem> = texts
        .into_iter()
        .map(|t| StandardListViewItem::from(SharedString::from(t)))
        .collect();
    ModelRc::new(VecModel::from(v))
}

fn rows(rows: Vec<Vec<String>>) -> ModelRc<ModelRc<StandardListViewItem>> {
    let v: Vec<ModelRc<StandardListViewItem>> = rows.into_iter().map(items).collect();
    ModelRc::new(VecModel::from(v))
}

fn level_label(level: Option<Level>) -> &'static str {
    match level {
        Some(Level::Light) => pick("Dal livello Leggero", "From Light"),
        Some(Level::Standard) => pick("Dal livello Standard", "From Standard"),
        Some(Level::Deep) => pick("Dal livello Profondo", "From Deep"),
        None => pick("Solo a mano", "By hand only"),
    }
}

fn split_patterns(s: &str) -> Vec<String> {
    s.split([',', ';'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect()
}

/// A rule as `App::editor_rule` reads it back from the editor when nothing
/// was changed: trimmed text, patterns split again, numbers capped to the
/// editor's range, `allow_users` dropped for per-user paths.
fn as_edited(r: &CustomRule) -> CustomRule {
    let path = r.path.trim().to_string();
    CustomRule {
        name: r.name.trim().to_string(),
        include: split_patterns(&r.include.join(", ")),
        exclude: split_patterns(&r.exclude.join(", ")),
        min_age_days: r.min_age_days.min(i32::MAX as u32),
        min_size_kb: r.min_size_kb.min(i32::MAX as u64),
        allow_users: r.allow_users && !is_per_user_template(&path),
        path,
        ..r.clone()
    }
}

/// Sends a scan or clean and forwards its progress to the UI thread.
fn call_streaming(request: &Request, dry_run: bool) -> Result<Response, IpcError> {
    onlyclean_ipc::call_with_progress(request, |p| {
        let p = p.clone();
        let _ = slint::invoke_from_event_loop(move || {
            with_app(move |app| app.on_progress(&p, dry_run))
        });
    })
}

/// `%ProgramData%\OnlyClean\backups`, where the service keeps HKLM backups.
fn machine_backup_dir() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| r"C:\ProgramData".into())
        .join("OnlyClean")
        .join("backups")
}

fn machine_backups() -> Vec<RegBackup> {
    onlyclean_registry::list_backups(&machine_backup_dir())
        .into_iter()
        .filter(|b| b.hive == Hive::Hklm)
        .collect()
}

fn machine_backup_names() -> HashSet<String> {
    machine_backups().into_iter().map(|b| b.name).collect()
}

/// The newest HKLM backup that was not there `before`.
fn new_machine_backup(before: &HashSet<String>) -> Option<RegBackup> {
    machine_backups()
        .into_iter()
        .filter(|b| !before.contains(&b.name))
        .max_by_key(|b| b.created)
}

/// Message for an HKLM clean answered directly by the service.
fn machine_clean_outcome(r: &RegCleanResult) -> Result<Option<String>, String> {
    let backup = r
        .backup
        .as_deref()
        .map(|b| format!(", backup {b}"))
        .unwrap_or_default();
    let skipped = if r.skipped.is_empty() {
        String::new()
    } else {
        let proposte = plural(r.skipped.len(), "proposta", "proposte");
        t!(
            ", {} non più {proposte}",
            ", {} no longer proposed",
            r.skipped.len()
        )
    };
    let noun = plural(r.removed.len(), "entry", "entries");
    let rimosse = plural(r.removed.len(), "voce rimossa", "voci rimosse");
    if r.failed.is_empty() {
        return Ok(Some(t!(
            "Registro di sistema: {} {rimosse}{skipped}{backup}.",
            "System registry: {} {noun} removed{skipped}{backup}.",
            r.removed.len()
        )));
    }
    let non_rimosse = plural(r.failed.len(), "non rimossa", "non rimosse");
    Err(t!(
        "registro di sistema: {} {rimosse}, {} {non_rimosse} ({}){backup}",
        "system registry: {} {noun} removed, {} not removed ({}){backup}",
        r.removed.len(),
        r.failed.len(),
        r.failed
            .iter()
            .map(|(id, e)| format!("{id}: {e}"))
            .collect::<Vec<_>>()
            .join("; ")
    ))
}

/// Message for an HKLM clean done through the elevated copy, from its result
/// and the backup the service wrote (the backup holds what was removed).
fn elevated_clean_outcome(
    result: Result<(), String>,
    backup: Option<&RegBackup>,
) -> Result<Option<String>, String> {
    match (result, backup) {
        (Ok(()), Some(b)) => {
            let noun = plural(b.entries, "entry", "entries");
            let rimosse = plural(b.entries, "voce rimossa", "voci rimosse");
            Ok(Some(t!(
                "Registro di sistema: {} {rimosse}, backup {}.",
                "System registry: {} {noun} removed, backup {}.",
                b.entries,
                b.name
            )))
        }
        (Ok(()), None) => Ok(Some(
            pick(
                "Registro di sistema: nessuna voce rimossa (non più proposte).",
                "System registry: no entry removed (no longer proposed).",
            )
            .into(),
        )),
        (Err(e), Some(b)) => {
            let noun = plural(b.entries, "entry", "entries");
            let voci = plural(b.entries, "voce", "voci");
            Err(t!(
                "{e}. Backup {} con {} {voci}: quelle non rimosse restano nell'elenco",
                "{e}. Backup {} with {} {noun}: those not removed stay in the list",
                b.name,
                b.entries
            ))
        }
        (Err(e), None) => Err(e),
    }
}

fn ipc_error(e: &IpcError) -> String {
    match e {
        IpcError::NotRunning => pick(
            "Il servizio OnlyClean non è in esecuzione.",
            "The OnlyClean service is not running.",
        )
        .into(),
        other => t!(
            "Servizio OnlyClean: {other}.",
            "OnlyClean service: {other}."
        ),
    }
}

impl App {
    fn say(&self, text: &str, error: bool) {
        self.win.set_message(text.into());
        self.win.set_message_is_error(error);
    }

    /// The user picked a language on the General page: store it (HKCU) and
    /// show everything again in it, without a restart.
    fn change_language(&mut self, index: i32) {
        let pref = usize::try_from(index)
            .ok()
            .and_then(|i| onlyclean_i18n::Pref::ALL.get(i).copied())
            .unwrap_or_default();
        let saved = onlyclean_i18n::set_user_pref(pref);
        apply_lang(onlyclean_i18n::resolve(
            onlyclean_i18n::env_override().as_deref(),
            pref,
            onlyclean_i18n::windows_lang(),
        ));
        self.push_config();
        if let Some(report) = self.report.clone() {
            self.push_report(report);
        }
        if !self.reg_entries.is_empty() && !self.win.get_reg_confirm() {
            self.reg_scan();
        }
        self.refresh();
        match saved {
            Ok(()) => self.say("", false),
            Err(e) => self.say(
                &t!("Lingua non salvata: {e}", "Language not saved: {e}"),
                true,
            ),
        }
    }

    fn is_admin(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.caller_is_admin)
    }

    fn open(&mut self) {
        let _ = self.win.show();
        self.win.window().set_minimized(false);
        // The pages have no Refresh button: what they show is read again now.
        self.refresh();
    }

    /// Hides the window; the elevated window ends instead, the tray icon
    /// of the user being another process.
    fn close_window(&self) {
        let _ = self.win.hide();
        if self.admin_window {
            let _ = slint::quit_event_loop();
        }
    }

    /// "Unlock settings": an administrator with a limited token reopens the
    /// window elevated (UAC), on the same page and with the changes not yet
    /// saved. This window then hides; the tray icon stays unprivileged.
    fn unlock(&mut self) {
        self.read_schedule();
        // A rule typed in the editor but not applied travels too; if it is
        // not valid, its error shows and nothing is unlocked.
        if self.editor_has_unapplied_rule() && !self.apply_editor_rule() {
            return;
        }
        let page = self.win.get_current_tab();
        let pending = (self.work != self.saved).then(|| self.work.clone());
        self.say(
            pick(
                "Conferma di amministratore richiesta (UAC)...",
                "Administrator confirmation requested (UAC)...",
            ),
            false,
        );
        spawn(
            self,
            move || win::open_admin_window(page, pending.as_ref()),
            |app, result| match result {
                Ok(()) => {
                    // The changes now live in the elevated window.
                    app.drop_changes();
                    app.say("", false);
                    let _ = app.win.hide();
                }
                Err(e) => app.say(&t!("Non sbloccato: {e}", "Not unlocked: {e}"), true),
            },
        );
    }

    // ------------------------------------------------------------ status

    fn refresh(&mut self) {
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        spawn(
            self,
            || {
                let status = onlyclean_ipc::call(&Request::Status);
                let config = onlyclean_ipc::call(&Request::GetConfig);
                let history = onlyclean_ipc::call(&Request::History { limit: 200 });
                let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
                let space = fsx::free_space(&PathBuf::from(format!("{drive}\\")));
                (status, config, history, drive, space)
            },
            |app, (status, config, history, drive, space)| {
                app.refreshing = false;
                app.disk = space;
                app.win.set_free_space(match space {
                    Some((free, total)) => t!(
                        "Spazio libero sul disco {drive} {} di {}",
                        "Free space on drive {drive} {} of {}",
                        format_bytes(free),
                        format_bytes(total)
                    )
                    .into(),
                    None => SharedString::new(),
                });
                match status {
                    Ok(Response::Status(s)) => app.on_status(s),
                    Ok(other) => app.on_disconnected(t!(
                        "Risposta inattesa: {other:?}",
                        "Unexpected answer: {other:?}"
                    )),
                    Err(e) => app.on_disconnected(ipc_error(&e)),
                }
                if let Ok(Response::Config { config }) = config {
                    if app.saved != config {
                        let editing = app.work != app.saved;
                        app.saved = config;
                        if !editing {
                            app.work = app.saved.clone();
                        }
                        app.push_config();
                        app.push_scan_outdated();
                    }
                    // The changes the unprivileged window had not saved.
                    if let Some(carried) = app.carried.take() {
                        app.work = carried;
                        app.push_config();
                    }
                }
                if let Ok(Response::History { runs }) = history {
                    app.history = runs;
                    app.push_history();
                }
                app.push_disk();
            },
        );
    }

    /// Disk bar of the Overview: used share, red below the low-space
    /// threshold of the schedule (10% when that trigger is off), and the
    /// space the last scan found.
    fn push_disk(&mut self) {
        match self.disk {
            Some((free, total)) if total > 0 => {
                let threshold = self.saved.triggers.low_disk_free_percent.unwrap_or(10);
                self.win
                    .set_disk_used((total - free.min(total)) as f32 / total as f32);
                self.win.set_disk_low(is_low(free, total, threshold));
            }
            _ => self.win.set_disk_used(-1.0),
        }
        let reclaimable = match &self.report {
            Some(r) if r.dry_run && !r.cancelled && r.total_bytes() > 0 => t!(
                "Recuperabili circa {} (ultima analisi)",
                "About {} can be freed (last scan)",
                format_bytes(r.total_bytes())
            ),
            _ => String::new(),
        };
        self.win.set_reclaimable(reclaimable.into());
    }

    fn on_disconnected(&mut self, why: String) {
        self.status = None;
        self.win.set_connected(false);
        self.win.set_is_admin(false);
        self.win.set_can_unlock(false);
        self.win.set_busy(false);
        self.tray.set_busy(false);
        self.win
            .set_status_facts(ModelRc::new(VecModel::from(vec![Fact {
                label: pick("Stato", "Status").into(),
                value: why.clone().into(),
            }])));
        self.tray.set_tip(
            pick(
                "OnlyClean: servizio non raggiungibile",
                "OnlyClean: service not reachable",
            )
            .into(),
        );
        self.say(&why, true);
    }

    fn on_status(&mut self, s: Status) {
        let fact = |label: &str, value: String| Fact {
            label: label.into(),
            value: value.into(),
        };
        let mut facts = vec![
            fact(
                pick("Stato", "Status"),
                t!(
                    "in esecuzione, versione {}",
                    "running, version {}",
                    s.version
                ),
            ),
            fact(
                pick("Utente", "User"),
                format!(
                    "{}{}",
                    shown_name(&s.caller),
                    if s.caller_is_admin {
                        pick(" (amministratore)", " (administrator)")
                    } else {
                        ""
                    }
                ),
            ),
            fact(
                pick("Ultima pulizia", "Last clean"),
                s.last_run
                    .as_ref()
                    .map_or_else(|| pick("nessuna", "none").into(), run_line),
            ),
        ];
        if s.busy {
            facts.push(fact(
                pick("Adesso", "Now"),
                pick("pulizia in corso", "cleaning").into(),
            ));
        }
        self.win.set_automatic_state(
            match s.paused_until {
                Some(t) => t!("In pausa fino al {}", "Paused until {}", win::local_time(t)),
                None => pick("Attive", "On").to_string(),
            }
            .into(),
        );
        self.win
            .set_config_path(shown_path(&s.config_path).as_ref().into());
        if s.protocol != PROTOCOL_VERSION {
            facts.push(fact(
                pick("Attenzione", "Warning"),
                t!(
                    "protocollo del servizio {} diverso da quello della tray {PROTOCOL_VERSION}: aggiorna OnlyClean",
                    "service protocol {} differs from the tray's {PROTOCOL_VERSION}: update OnlyClean",
                    s.protocol
                ),
            ));
        }
        self.win
            .set_status_facts(ModelRc::new(VecModel::from(facts)));
        self.win.set_connected(true);
        self.win.set_is_admin(s.caller_is_admin);
        self.win
            .set_can_unlock(!s.caller_is_admin && win::is_limited_admin());
        self.win.set_busy(s.busy);
        self.win.set_paused(s.paused_until.is_some());
        self.tray.set_busy(s.busy);
        self.tray.set_paused(s.paused_until.is_some());
        let tip = match (&s.paused_until, &s.last_run) {
            (Some(_), _) => pick(
                "OnlyClean: pulizie automatiche in pausa",
                "OnlyClean: automatic cleans paused",
            )
            .to_string(),
            (None, Some(r)) => t!(
                "OnlyClean: ultima pulizia {}, liberati {}",
                "OnlyClean: last clean {}, freed {}",
                win::local_time(r.started),
                format_bytes(r.deleted_bytes)
            ),
            (None, None) => "OnlyClean".to_string(),
        };
        self.tray
            .set_tip(tip.chars().take(120).collect::<String>().into());
        if self.win.get_message_is_error() || self.first_status {
            self.say("", false);
        }

        // Notify runs that finished since the last look (not at startup).
        // The elevated window leaves it to the tray, which runs too.
        let started = s.last_run.as_ref().map(|r| r.started);
        // At startup too: the startup clean may have ended before the tray.
        if !self.admin_window && started.is_some() && started != self.last_seen_run {
            win::refresh_recycle_bin_icon();
        }
        if !self.first_status
            && !self.admin_window
            && started.is_some()
            && started != self.last_seen_run
            && let Some(r) = &s.last_run
            && !r.dry_run
        {
            let noun = plural(r.deleted_files, "file", "files");
            win::toast(
                &t!(
                    "Pulizia completata ({})",
                    "Clean completed ({})",
                    r.trigger.label()
                ),
                &t!(
                    "Liberati {} in {} file{}",
                    "Freed {} in {} {noun}{}",
                    format_bytes(r.deleted_bytes),
                    r.deleted_files,
                    if r.locked_files > 0 {
                        t!(", {} in uso", ", {} in use", r.locked_files)
                    } else {
                        String::new()
                    }
                ),
            );
        }
        self.last_seen_run = started;
        self.first_status = false;
        self.status = Some(s);
    }

    fn push_history(&self) {
        let mut runs: Vec<&RunSummary> = self.history.iter().collect();
        if let Some(s) = self.history_sort {
            runs.sort_by(|a, b| {
                directed(history_key(a, s.column).cmp(&history_key(b, s.column)), s)
            });
        }
        self.win.set_history_rows(rows(
            runs.iter()
                .map(|r| {
                    vec![
                        win::local_time(r.started),
                        if r.cancelled {
                            t!("{} (annullata)", "{} (cancelled)", r.trigger.label())
                        } else {
                            r.trigger.label().to_string()
                        },
                        shown_name(r.scope_label()).into_owned(),
                        format_bytes(r.deleted_bytes),
                        r.deleted_files.to_string(),
                        r.errors.to_string(),
                    ]
                })
                .collect(),
        ));
    }

    // ------------------------------------------------------------ runs

    fn run_request(&self) -> RunRequest {
        RunRequest {
            level: None,
            only: Vec::new(),
            all_users: self.is_admin() && self.win.get_all_users(),
            progress: true,
        }
    }

    fn run_scan(&mut self) {
        let request = Request::Scan(self.run_request());
        // The progress row says it is running.
        self.say("", false);
        self.start_running(pick("Analisi in corso...", "Scanning..."));
        self.win.set_scanned_all_users(self.win.get_all_users());
        spawn(
            self,
            move || {
                // Read before the scan: if it changes in between, the scan
                // counts as outdated, never the other way round.
                let config = match onlyclean_ipc::call(&Request::GetConfig) {
                    Ok(Response::Config { config }) => Some(config),
                    _ => None,
                };
                (config, call_streaming(&request, true))
            },
            |app, (config, result)| {
                app.stop_running();
                app.scanned = config.map(|c| cleaned_by(&c));
                app.push_scan_outdated();
                app.on_run_result(result, true);
            },
        );
    }

    /// Whether the settings changed what a clean would do since the scan.
    fn push_scan_outdated(&self) {
        self.win
            .set_scan_outdated(is_outdated(self.scanned.as_deref(), &self.saved));
    }

    fn run_clean(&mut self) {
        self.win.set_clean_confirm(false);
        let request = Request::Clean(self.run_request());
        self.say("", false);
        self.tray.set_busy(true);
        self.start_running(pick("Pulizia in corso...", "Cleaning..."));
        spawn(
            self,
            move || call_streaming(&request, false),
            |app, result| {
                app.stop_running();
                app.on_run_result(result, false);
                app.refresh();
            },
        );
    }

    /// Also greys out Scan / Scan and clean in the tray menu: a second run would
    /// only get "busy" and hide this one's progress.
    fn start_running(&mut self, label: &str) {
        self.win.set_running(true);
        self.tray.set_running(true);
        self.win.set_run_progress(0.0);
        self.win.set_run_text(label.into());
    }

    fn stop_running(&mut self) {
        self.win.set_running(false);
        self.tray.set_running(false);
        self.win.set_run_progress(0.0);
        self.win.set_run_text(SharedString::new());
    }

    fn on_progress(&mut self, p: &Progress, dry_run: bool) {
        if self.win.get_running() {
            self.win.set_run_progress(p.fraction());
            self.win.set_run_text(p.line(dry_run).into());
        }
    }

    /// Stops the scan or clean started from this window: our own run, so no
    /// administrator is needed.
    fn cancel_own(&mut self) {
        self.win
            .set_run_text(pick("Annullamento in corso...", "Cancelling...").into());
        std::thread::spawn(|| {
            let message = match onlyclean_ipc::call(&Request::Cancel) {
                Ok(Response::Ok) => None,
                Ok(Response::Denied { message } | Response::Error { message }) => Some(message),
                Ok(other) => Some(t!(
                    "risposta inattesa: {other:?}",
                    "unexpected answer: {other:?}"
                )),
                Err(e) => Some(ipc_error(&e)),
            };
            if let Some(m) = message {
                let _ = slint::invoke_from_event_loop(move || {
                    with_app(move |app| {
                        app.say(
                            &t!("Annullamento non riuscito: {m}", "Cancel failed: {m}"),
                            true,
                        )
                    })
                });
            }
        });
    }

    /// From the tray menu: our own run if there is one, otherwise the clean
    /// in progress (an automatic one), which needs an administrator.
    fn cancel_any(&mut self) {
        if self.win.get_running() {
            self.cancel_own();
        } else {
            self.admin_request(Request::Cancel);
        }
    }

    fn on_run_result(&mut self, result: Result<Response, IpcError>, scan: bool) {
        if scan {
            self.win.set_scan_incomplete(!is_complete(&result));
        }
        match result {
            Ok(Response::Report(report)) if report.cancelled => {
                let files = if scan {
                    report.total_files()
                } else {
                    report.deleted_files()
                };
                let noun = plural(files, "file", "files");
                let text = if scan {
                    t!(
                        "Analisi annullata: trovati {} in {} file fino a quel momento.",
                        "Scan cancelled: found {} in {} {noun} up to then.",
                        format_bytes(report.total_bytes()),
                        report.total_files()
                    )
                } else {
                    t!(
                        "Pulizia annullata: liberati {} in {} file prima dell'interruzione.",
                        "Clean cancelled: freed {} in {} {noun} before stopping.",
                        format_bytes(report.deleted_bytes()),
                        report.deleted_files()
                    )
                };
                self.say(&text, false);
                self.push_report(report);
            }
            // On Preview the summary next to Scan already says it.
            Ok(Response::Report(report)) if self.win.get_current_tab() == PREVIEW_TAB => {
                self.say("", false);
                self.push_report(report);
            }
            Ok(Response::Report(report)) => {
                let files = if scan {
                    report.total_files()
                } else {
                    report.deleted_files()
                };
                let noun = plural(files, "file", "files");
                self.say(
                    &if scan {
                        t!(
                            "Analisi completata: {} in {} file.",
                            "Scan completed: {} in {} {noun}.",
                            format_bytes(report.total_bytes()),
                            report.total_files()
                        )
                    } else {
                        t!(
                            "Pulizia completata: liberati {} in {} file.",
                            "Clean completed: freed {} in {} {noun}.",
                            format_bytes(report.deleted_bytes()),
                            report.deleted_files()
                        )
                    },
                    false,
                );
                self.push_report(report);
            }
            Ok(Response::Busy) => self.say(
                pick(
                    "Il servizio sta già pulendo: riprova tra poco.",
                    "The service is already cleaning: try again shortly.",
                ),
                true,
            ),
            Ok(Response::Denied { message }) => self.say(
                &t!("Non consentito: {message}", "Not allowed: {message}"),
                true,
            ),
            Ok(Response::Error { message }) => self.say(&message, true),
            Ok(other) => self.say(
                &t!(
                    "Risposta inattesa: {other:?}",
                    "Unexpected answer: {other:?}"
                ),
                true,
            ),
            Err(e) => self.say(&ipc_error(&e), true),
        }
    }

    fn push_report(&mut self, report: Report) {
        // A scan and a clean have different columns: back to the default
        // order when the kind changes.
        if self
            .report
            .as_ref()
            .is_some_and(|r| r.dry_run != report.dry_run)
        {
            self.preview_sort = None;
        }
        self.show_report(report, None);
    }

    /// Fills Preview from `report` in the current order, selecting the
    /// category `keep` if it has a row, otherwise the first one.
    fn show_report(&mut self, mut report: Report, keep: Option<&str>) {
        sort_categories(&mut report.categories, self.preview_sort, !report.dry_run);
        let total = format_bytes(report.total_bytes());
        let files = report.total_files();
        let freed = format_bytes(report.deleted_bytes());
        let noun = plural(files, "file", "files");
        self.win.set_preview_summary(
            if report.dry_run {
                t!(
                    "Analisi: {total} in {files} file",
                    "Scan: {total} in {files} {noun}"
                )
            } else {
                t!(
                    "Pulizia: {total} in {files} file, liberati {freed}",
                    "Clean: {total} in {files} {noun}, freed {freed}"
                )
            }
            .into(),
        );
        // Categories with nothing at all go in one note instead of rows of
        // zeros; they are sorted last, so row i is still categories[i].
        let (shown, empty): (Vec<_>, Vec<_>) = report
            .categories
            .iter()
            .partition(|c| !is_empty_category(c));
        self.win.set_preview_cleaned(!report.dry_run);
        self.win.set_preview_rows(rows(
            shown
                .iter()
                .map(|c| {
                    let mut row = vec![
                        onlyclean_core::category_name(&c.id, &c.name).into_owned(),
                        c.files.to_string(),
                        format_bytes(c.bytes),
                    ];
                    if !report.dry_run {
                        row.push(format_bytes(c.deleted_bytes));
                    }
                    row.push(c.locked_files.to_string());
                    row.push(c.error_count.to_string());
                    row
                })
                .collect(),
        ));
        let mut notes: Vec<SharedString> = report.notes.iter().map(|n| (&**n).into()).collect();
        if !empty.is_empty() {
            let names = empty
                .iter()
                .map(|c| onlyclean_core::category_name(&c.id, &c.name).into_owned())
                .collect::<Vec<_>>()
                .join(", ");
            notes.push(
                t!(
                    "Niente da pulire in: {names}.",
                    "Nothing to clean in: {names}."
                )
                .into(),
            );
        }
        self.win
            .set_preview_notes(ModelRc::new(VecModel::from(notes)));
        let first = match keep.and_then(|id| shown.iter().position(|c| c.id == id)) {
            Some(i) => i as i32,
            None if shown.is_empty() => -1,
            None => 0,
        };
        self.report = Some(report);
        // A category is always selected, so its files show at once.
        self.win.set_preview_selected(first);
        self.show_largest(first);
        self.push_disk();
    }

    fn show_largest(&self, index: i32) {
        let files = self
            .report
            .as_ref()
            .and_then(|r| r.categories.get(usize::try_from(index).ok()?))
            .map(|c| {
                if c.largest.is_empty() && c.files > 0 {
                    vec![
                        pick(
                            "(nomi dei file non disponibili per questa categoria)",
                            "(file names not available for this category)",
                        )
                        .to_string(),
                    ]
                } else {
                    c.largest
                        .iter()
                        .map(|(p, s)| file_line(&shown_path(p), *s))
                        .collect()
                }
            })
            .unwrap_or_default();
        self.win.set_largest_files(items(files));
    }

    // ------------------------------------------------------------ settings

    /// Requests that need an elevated administrator: sent directly when we
    /// already are one, otherwise through an elevated copy (UAC prompt).
    fn admin_request(&mut self, request: Request) {
        let direct = self.is_admin();
        self.say(
            if direct {
                pick("Invio al servizio...", "Sending to the service...")
            } else {
                pick(
                    "Conferma di amministratore richiesta (UAC)...",
                    "Administrator confirmation requested (UAC)...",
                )
            },
            false,
        );
        let saved_config = match &request {
            Request::SetConfig { config } => Some(config.clone()),
            _ => None,
        };
        let registry = matches!(
            &request,
            Request::RegistryClean { .. } | Request::RegistryRestore { .. }
        );
        spawn(
            self,
            move || {
                if direct {
                    match onlyclean_ipc::call(&request) {
                        Ok(Response::Ok) => Ok(None),
                        Ok(Response::RegistryRestored { values }) => {
                            let noun = plural(values, "value", "values");
                            let scritti = plural(values, "valore scritto", "valori scritti");
                            Ok(Some(t!(
                                "Registro di sistema ripristinato: {values} {scritti}.",
                                "System registry restored: {values} {noun} written."
                            )))
                        }
                        Ok(Response::RegistryCleaned(r)) => machine_clean_outcome(&r),
                        Ok(Response::Denied { message }) => {
                            Err(t!("non consentito: {message}", "not allowed: {message}"))
                        }
                        Ok(Response::Error { message }) => Err(message),
                        Ok(other) => Err(t!(
                            "risposta inattesa: {other:?}",
                            "unexpected answer: {other:?}"
                        )),
                        Err(e) => Err(ipc_error(&e)),
                    }
                } else {
                    // The elevated copy only returns an exit code: the
                    // outcome is read from the service's backup folder,
                    // which every user can list.
                    let before = machine_backup_names();
                    let result = win::run_elevated(&request);
                    match &request {
                        Request::RegistryClean { .. } => {
                            let backup = new_machine_backup(&before);
                            elevated_clean_outcome(result, backup.as_ref())
                        }
                        Request::RegistryRestore { name } => result.map(|()| {
                            Some(t!(
                                "Registro di sistema ripristinato da {name}.",
                                "System registry restored from {name}."
                            ))
                        }),
                        _ => result.map(|()| None),
                    }
                }
            },
            move |app, result| {
                match result {
                    Ok(message) => {
                        if let Some(config) = saved_config {
                            app.saved = config;
                            app.push_config();
                            app.push_scan_outdated();
                            app.say(pick("Impostazioni salvate.", "Settings saved."), false);
                            if std::mem::take(&mut app.close_after_save) {
                                app.win.set_close_prompt(false);
                                app.close_window();
                            }
                        } else {
                            app.say(message.as_deref().unwrap_or(pick("Fatto.", "Done.")), false);
                        }
                    }
                    Err(e) => {
                        // A failed save from the close prompt leaves the
                        // window open with the error.
                        app.close_after_save = false;
                        app.win.set_close_prompt(false);
                        app.say(&t!("Non riuscito: {e}", "Failed: {e}"), true);
                    }
                }
                app.refresh();
                if registry {
                    app.reg_scan();
                }
            },
        );
    }

    // ------------------------------------------------------------ registry

    fn reg_scan(&mut self) {
        self.win.set_reg_confirm(false);
        self.win
            .set_reg_summary(pick("Analisi del registro...", "Scanning the registry...").into());
        self.win.set_reg_scanning(true);
        spawn(
            self,
            || {
                let mut entries = onlyclean_registry::scan(Hive::Hkcu);
                entries.extend(onlyclean_registry::scan(Hive::Hklm));
                let mut backups =
                    onlyclean_registry::list_backups(&onlyclean_registry::user_backup_dir());
                backups.retain(|b| b.hive == Hive::Hkcu);
                // HKLM backups: the service folder is readable by every user.
                backups.extend(
                    onlyclean_registry::list_backups(&machine_backup_dir())
                        .into_iter()
                        .filter(|b| b.hive == Hive::Hklm),
                );
                backups.sort_by_key(|b| std::cmp::Reverse(b.created));
                (entries, backups)
            },
            |app, (entries, backups)| {
                app.win.set_reg_scanning(false);
                app.win.set_reg_summary(
                    if entries.is_empty() {
                        pick("Niente da proporre.", "Nothing to propose.").to_string()
                    } else {
                        let noun = plural(entries.len(), "entry", "entries");
                        let proposte = plural(entries.len(), "voce proposta", "voci proposte");
                        t!("{} {proposte}.", "{} {noun} proposed.", entries.len())
                    }
                    .into(),
                );
                let rows: Vec<RegRow> = entries
                    .iter()
                    .map(|e| RegRow {
                        title: format!(
                            "{}, {}{}",
                            e.category.label(),
                            e.hive.short(),
                            if e.needs_admin() {
                                pick(", amministratore", ", administrator")
                            } else {
                                ""
                            }
                        )
                        .into(),
                        name: e.name.clone().into(),
                        reason: format!("{}\n{}", e.reason, e.id()).into(),
                        selected: false,
                    })
                    .collect();
                app.win.set_reg_rows(ModelRc::new(VecModel::from(rows)));
                app.win.set_reg_selected_count(0);
                app.win.set_reg_backups(items(backups.iter().map(|b| {
                    let noun = plural(b.entries, "entry", "entries");
                    let voci = plural(b.entries, "voce", "voci");
                    t!(
                        "{}   {}   {} {voci}",
                        "{}   {}   {} {noun}",
                        win::local_time(b.created),
                        b.name,
                        b.entries
                    )
                })));
                app.win.set_reg_backup_selected(-1);
                app.reg_entries = entries;
                app.reg_backups = backups;
            },
        );
    }

    fn reg_toggle(&mut self, index: i32, on: bool) {
        let rows = self.win.get_reg_rows();
        if let Some(mut row) = rows.row_data(index as usize) {
            row.selected = on;
            rows.set_row_data(index as usize, row);
        }
        self.update_reg_count();
    }

    fn reg_select_all(&mut self, on: bool) {
        let rows = self.win.get_reg_rows();
        for i in 0..rows.row_count() {
            if let Some(mut row) = rows.row_data(i) {
                row.selected = on;
                rows.set_row_data(i, row);
            }
        }
        self.update_reg_count();
    }

    fn update_reg_count(&self) {
        let n = self
            .win
            .get_reg_rows()
            .iter()
            .filter(|r| r.selected)
            .count();
        self.win.set_reg_selected_count(n as i32);
    }

    fn reg_selected(&self) -> Vec<RegEntry> {
        self.win
            .get_reg_rows()
            .iter()
            .zip(&self.reg_entries)
            .filter(|(row, _)| row.selected)
            .map(|(_, e)| e.clone())
            .collect()
    }

    /// First click: ask for confirmation. Second: HKCU entries here, then
    /// HKLM entries through the service as administrator (UAC).
    fn reg_clean(&mut self) {
        if !self.win.get_reg_confirm() {
            self.win.set_reg_confirm(true);
            return;
        }
        self.win.set_reg_confirm(false);
        let selected = self.reg_selected();
        let ids = |hive: Hive| -> Vec<String> {
            selected
                .iter()
                .filter(|e| e.hive == hive)
                .map(RegEntry::id)
                .collect()
        };
        let user = ids(Hive::Hkcu);
        let (machine, machine_categories) = machine_selection(&self.reg_entries, &selected);
        self.say(
            pick(
                "Backup e rimozione delle voci del registro...",
                "Backing up and removing the registry entries...",
            ),
            false,
        );
        spawn(
            self,
            move || {
                if user.is_empty() {
                    return Ok(None);
                }
                onlyclean_registry::clean(Hive::Hkcu, &user, &onlyclean_registry::user_backup_dir())
                    .map(Some)
                    .map_err(|e| {
                        t!(
                            "backup non riuscito, nessuna modifica: {e}",
                            "backup failed, nothing changed: {e}"
                        )
                    })
            },
            move |app, result| {
                match result {
                    Ok(Some(r)) => {
                        let noun = plural(r.removed.len(), "entry", "entries");
                        let rimosse = plural(r.removed.len(), "voce rimossa", "voci rimosse");
                        if r.failed.is_empty() {
                            app.say(
                                &t!(
                                    "Registro utente: {} {rimosse}, backup salvato.",
                                    "User registry: {} {noun} removed, backup saved.",
                                    r.removed.len()
                                ),
                                false,
                            );
                        } else {
                            let riuscite = plural(r.failed.len(), "riuscita", "riuscite");
                            app.say(
                                &t!(
                                    "Registro utente: {} {rimosse}, {} non {riuscite}.",
                                    "User registry: {} {noun} removed, {} failed.",
                                    r.removed.len(),
                                    r.failed.len()
                                ),
                                true,
                            );
                        }
                    }
                    Ok(None) => {}
                    Err(e) => app.say(&e, true),
                }
                if machine.is_empty() && machine_categories.is_empty() {
                    app.reg_scan();
                } else {
                    app.admin_request(Request::RegistryClean {
                        ids: machine,
                        categories: machine_categories,
                    });
                }
            },
        );
    }

    fn reg_restore(&mut self, index: i32) {
        let Some(backup) = self.reg_backups.get(index as usize).cloned() else {
            return;
        };
        match backup.hive {
            Hive::Hklm => self.admin_request(Request::RegistryRestore { name: backup.name }),
            Hive::Hkcu => {
                self.say(
                    &t!("Ripristino di {}...", "Restoring {}...", backup.name),
                    false,
                );
                spawn(
                    self,
                    move || {
                        let path = onlyclean_registry::user_backup_dir().join(&backup.name);
                        onlyclean_registry::restore(&path, Hive::Hkcu)
                            .map(|restored| {
                                let n = restored.values;
                                let noun = plural(n, "value", "values");
                                let valori = plural(n, "valore", "valori");
                                let done = t!(
                                    "Ripristinato {}: {n} {valori}.",
                                    "Restored {}: {n} {noun}.",
                                    backup.name
                                );
                                std::iter::once(done)
                                    .chain(restored.notes)
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            })
                            .map_err(|e| t!("Ripristino non riuscito: {e}", "Restore failed: {e}"))
                    },
                    |app, result| {
                        match result {
                            Ok(m) => app.say(&m, false),
                            Err(e) => app.say(&e, true),
                        }
                        app.reg_scan();
                    },
                );
            }
        }
    }

    fn save(&mut self) {
        self.read_schedule();
        if let Err(e) = self.work.validate() {
            self.close_after_save = false;
            self.win.set_close_prompt(false);
            return self.say(&e.to_string(), true);
        }
        self.admin_request(Request::SetConfig {
            config: self.work.clone(),
        });
    }

    fn read_schedule(&mut self) {
        let w = &self.win;
        let t = &mut self.work.triggers;
        t.on_boot = w.get_on_boot();
        t.on_logon = w.get_on_logon();
        t.interval_hours = w
            .get_interval_on()
            .then(|| w.get_interval_hours().clamp(1, 720) as u32);
        t.low_disk_free_percent = w
            .get_low_disk_on()
            .then(|| w.get_low_disk_percent().clamp(1, 90) as u8);
        self.work.schedule_locked_on_reboot = w.get_locked_on_reboot();
        self.push_dirty();
    }

    /// The footer buttons and the • after the title of each changed page.
    fn push_dirty(&self) {
        let (w, s) = (&self.work, &self.saved);
        self.win.set_dirty(w != s);
        self.win
            .set_dirty_levels(w.level != s.level || w.providers != s.providers);
        self.win
            .set_dirty_general(w.schedule_locked_on_reboot != s.schedule_locked_on_reboot);
        self.win.set_dirty_schedule(w.triggers != s.triggers);
        self.win.set_dirty_rules(w.custom_rules != s.custom_rules);
    }

    /// Shows `work` in the settings tabs.
    fn push_config(&self) {
        let c = &self.work;
        let w = &self.win;
        w.set_level(Level::ALL.iter().position(|l| *l == c.level).unwrap_or(1) as i32);
        // As `on_reset_providers`: a standard user keeps the system ones.
        w.set_can_reset(builtin_providers().iter().any(|p| {
            c.providers.contains_key(&p.id) && (self.is_admin() || p.scope != Scope::System)
        }));
        let providers: Vec<ProviderRow> = builtin_providers()
            .iter()
            .map(|p| ProviderRow {
                id: p.id.clone().into(),
                name: p.name.clone().into(),
                description: p.description.clone().into(),
                system: p.scope == Scope::System,
                level: if p.min_level.is_some_and(|l| l <= c.level) {
                    SharedString::new()
                } else {
                    level_label(p.min_level).into()
                },
                enabled: c.is_enabled(p),
                overridden: c.providers.contains_key(&p.id),
            })
            .collect();
        w.set_providers(ModelRc::new(VecModel::from(providers)));
        w.set_locked_on_reboot(c.schedule_locked_on_reboot);
        w.set_on_boot(c.triggers.on_boot);
        w.set_on_logon(c.triggers.on_logon);
        w.set_interval_on(c.triggers.interval_hours.is_some());
        w.set_interval_hours(c.triggers.interval_hours.unwrap_or(24) as i32);
        w.set_low_disk_on(c.triggers.low_disk_free_percent.is_some());
        w.set_low_disk_percent(i32::from(c.triggers.low_disk_free_percent.unwrap_or(10)));
        w.set_rules_items(items(c.custom_rules.iter().map(|r| {
            let off = if r.enabled {
                ""
            } else {
                pick("(spenta) ", "(off) ")
            };
            format!("{off}{}", r.name)
        })));
        if w.get_selected_rule() >= c.custom_rules.len() as i32 {
            w.set_selected_rule(-1);
        }
        self.push_dirty();
    }

    // ------------------------------------------------------------ rules

    fn select_rule(&mut self, index: i32) {
        let rule = usize::try_from(index)
            .ok()
            .and_then(|i| self.work.custom_rules.get(i).cloned());
        let w = &self.win;
        w.set_selected_rule(if rule.is_some() { index } else { -1 });
        let r = rule.unwrap_or_default();
        w.set_edit_name(r.name.clone().into());
        w.set_edit_path(r.path.clone().into());
        w.set_edit_enabled(r.enabled);
        w.set_edit_include(r.include.join(", ").into());
        w.set_edit_exclude(r.exclude.join(", ").into());
        w.set_edit_min_age_days(r.min_age_days.min(i32::MAX as u32) as i32);
        w.set_edit_min_size_kb(r.min_size_kb.min(i32::MAX as u64) as i32);
        w.set_edit_recursive(r.recursive);
        w.set_edit_remove_empty_dirs(r.remove_empty_dirs);
        w.set_edit_action(match r.action {
            Action::Delete => 0,
            Action::RecycleBin => 1,
            Action::ReportOnly => 2,
        });
        w.set_edit_allow_users(r.allow_users);
        w.set_edit_is_system(!r.path.is_empty() && !is_per_user_template(&r.path));
        w.set_rule_test_result(SharedString::new());
        w.set_rule_test_files(items(Vec::new()));
        w.set_edit_path_note(SharedString::new());
    }

    /// Result of "Browse...": a folder in the user's profile is written with
    /// its per-user variable, so the rule applies to every user.
    fn folder_picked(&mut self, picked: Result<Option<String>, String>) {
        let path = match picked {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(e) => return self.say(&e, true),
        };
        let (path, note) = match crate::folder::portable_path(&path) {
            Some((portable, var)) => (
                portable,
                t!(
                    "La cartella è nel tuo profilo: scritta con %{var}% così la regola vale per ogni utente.",
                    "The folder is in your profile: written with %{var}% so the rule applies to every user."
                ),
            ),
            None => (path, String::new()),
        };
        self.win.set_edit_is_system(!is_per_user_template(&path));
        self.win.set_edit_path(path.into());
        self.win.set_edit_path_note(note.into());
    }

    fn editor_rule(&self) -> CustomRule {
        let w = &self.win;
        let path = w.get_edit_path().trim().to_string();
        CustomRule {
            name: w.get_edit_name().trim().to_string(),
            enabled: w.get_edit_enabled(),
            include: split_patterns(&w.get_edit_include()),
            exclude: split_patterns(&w.get_edit_exclude()),
            min_age_days: w.get_edit_min_age_days().max(0) as u32,
            min_size_kb: w.get_edit_min_size_kb().max(0) as u64,
            recursive: w.get_edit_recursive(),
            remove_empty_dirs: w.get_edit_remove_empty_dirs(),
            action: match w.get_edit_action() {
                0 => Action::Delete,
                1 => Action::RecycleBin,
                _ => Action::ReportOnly,
            },
            allow_users: w.get_edit_allow_users() && !is_per_user_template(&path),
            path,
        }
    }

    /// The editor differs from the rule it shows (or from an empty new rule).
    fn editor_has_unapplied_rule(&self) -> bool {
        let shown = usize::try_from(self.win.get_selected_rule())
            .ok()
            .and_then(|i| self.work.custom_rules.get(i))
            .cloned()
            .unwrap_or_default();
        self.editor_rule() != as_edited(&shown)
    }

    fn apply_rule(&mut self) {
        self.apply_editor_rule();
    }

    /// Puts the editor's rule in the list; false, with the error shown, if
    /// the settings would not be valid.
    fn apply_editor_rule(&mut self) -> bool {
        let rule = self.editor_rule();
        let mut next = self.work.clone();
        let selected = usize::try_from(self.win.get_selected_rule()).ok();
        let index = match selected {
            Some(i) if i < next.custom_rules.len() => {
                next.custom_rules[i] = rule;
                i
            }
            _ => {
                next.custom_rules.push(rule);
                next.custom_rules.len() - 1
            }
        };
        if let Err(e) = next.validate() {
            self.say(&e.to_string(), true);
            return false;
        }
        self.work = next;
        self.push_config();
        self.win.set_selected_rule(index as i32);
        self.say(
            pick(
                "Regola pronta: premi \"Salva impostazioni\" per applicarla.",
                "Rule ready: press \"Save settings\" to apply it.",
            ),
            false,
        );
        true
    }

    /// Back to the saved settings, with an empty rule editor: a rule left
    /// there would count as not applied yet, and the next unlock would carry
    /// it again or refuse it as a duplicate.
    fn drop_changes(&mut self) {
        self.work = self.saved.clone();
        self.push_config();
        self.select_rule(-1);
    }

    fn delete_rule(&mut self) {
        if let Ok(i) = usize::try_from(self.win.get_selected_rule())
            && i < self.work.custom_rules.len()
        {
            self.work.custom_rules.remove(i);
            self.push_config();
            self.select_rule(-1);
        }
    }

    /// Lists the files the rule in the editor matches, with the user's own
    /// rights and without deleting anything.
    fn test_rule(&mut self) {
        let rule = self.editor_rule();
        if rule.path.is_empty() {
            return self.say(
                pick(
                    "Indica la cartella da provare.",
                    "Enter the folder to test.",
                ),
                true,
            );
        }
        let provider: ProviderDef = CustomRule {
            action: Action::ReportOnly,
            ..rule
        }
        .to_provider();
        self.win
            .set_rule_test_result(pick("Prova in corso...", "Testing...").into());
        spawn(
            self,
            move || onlyclean_engine::run(&[provider], &Options::new(true, Target::CurrentUser)),
            |app, report| {
                let Some(c) = report.categories.first() else {
                    app.win.set_rule_test_result(
                        report
                            .notes
                            .first()
                            .map_or(pick("Nessun risultato.", "No result."), |n| n)
                            .into(),
                    );
                    return;
                };
                let file_noun = plural(c.files, "file", "files");
                let cartelle = plural(c.roots.len(), "cartella", "cartelle");
                let folder_noun = plural(c.roots.len(), "folder", "folders");
                let mut text = t!(
                    "{} file, {} in {} {cartelle}.",
                    "{} {file_noun}, {} in {} {folder_noun}.",
                    c.files,
                    format_bytes(c.bytes),
                    c.roots.len()
                );
                if c.roots.is_empty() && c.refused.is_empty() {
                    text.push_str(pick(
                        " La cartella non esiste.",
                        " The folder does not exist.",
                    ));
                }
                for r in &c.refused {
                    text.push_str(&t!(
                        " Rifiutata dalla protezione: {r}.",
                        " Refused by the guard: {r}."
                    ));
                }
                if c.error_count > 0 {
                    let noun = plural(c.error_count, "error", "errors");
                    let errori = plural(c.error_count, "errore", "errori");
                    text.push_str(&t!(
                        " {} {errori} (permessi?).",
                        " {} {noun} (permissions?).",
                        c.error_count
                    ));
                }
                app.win.set_rule_test_result(text.into());
                app.win
                    .set_rule_test_files(items(c.largest.iter().map(|(p, s)| file_line(p, *s))));
            },
        );
    }
}

fn run_line(r: &RunSummary) -> String {
    let noun = plural(r.deleted_files, "file", "files");
    t!(
        "{} ({}, {}): liberati {} in {} file{}{}",
        "{} ({}, {}): freed {} in {} {noun}{}{}",
        win::local_time(r.started),
        r.trigger.label(),
        shown_name(r.scope_label()),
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
}

/// The HKLM part of a registry selection, as sent to the service: a
/// category whose proposed HKLM entries are all selected goes by name (the
/// service scans again and takes all of it), the others by id. This keeps
/// the request short enough for the UAC command line.
fn machine_selection(
    proposed: &[RegEntry],
    selected: &[RegEntry],
) -> (Vec<String>, Vec<RegCategory>) {
    let machine = |e: &&RegEntry| e.hive == Hive::Hklm;
    let mut ids = Vec::new();
    let mut categories = Vec::new();
    for category in RegCategory::ALL {
        let picked: Vec<&RegEntry> = selected
            .iter()
            .filter(machine)
            .filter(|e| e.category == category)
            .collect();
        if picked.is_empty() {
            continue;
        }
        let total = proposed
            .iter()
            .filter(machine)
            .filter(|e| e.category == category)
            .count();
        if picked.len() == total && total > 1 {
            categories.push(category);
        } else {
            ids.extend(picked.iter().map(|e| e.id()));
        }
    }
    (ids, categories)
}

/// The run got to the end: only such a scan can be confirmed into a clean,
/// because a partial or older table does not show all it would delete.
fn is_complete(result: &Result<Response, IpcError>) -> bool {
    matches!(result, Ok(Response::Report(r)) if !r.cancelled)
}

/// What a clean with `config` looks at. Without names and descriptions, which
/// follow the language.
fn cleaned_by(config: &Config) -> Vec<ProviderDef> {
    let mut providers = config.active_providers();
    for p in &mut providers {
        p.name.clear();
        p.description.clear();
    }
    providers
}

/// A clean with `saved` would not clean what was `scanned`. Settings that do
/// not change what is cleaned, such as the schedule, do not count.
fn is_outdated(scanned: Option<&[ProviderDef]>, saved: &Config) -> bool {
    scanned != Some(cleaned_by(saved).as_slice())
}

/// Free space below `percent` of the drive.
fn is_low(free: u64, total: u64, percent: u8) -> bool {
    u128::from(free) * 100 < u128::from(total) * u128::from(percent)
}

/// A line of a file list: size, file name, then its folder. The name comes
/// first because a long line is cut at the end.
fn file_line(path: &str, size: u64) -> String {
    let size = format_bytes(size);
    // Figure spaces are as wide as a digit, so the sizes line up.
    let pad = "\u{2007}".repeat(9usize.saturating_sub(size.len()));
    let size = format!("{pad}{size}");
    match path.rsplit_once('\\') {
        Some((folder, name)) if !name.is_empty() => format!("{size}   {name}  ·  {folder}"),
        _ => format!("{size}   {path}"),
    }
}

/// An account as the window shows it. Debug builds with
/// ONLYCLEAN_HIDE_PROFILE set (screenshots) write made-up names instead of
/// those of the computer and the user.
fn shown_name(name: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(debug_assertions)]
    if std::env::var_os("ONLYCLEAN_HIDE_PROFILE").is_some()
        && let Ok(user) = std::env::var("USERNAME")
    {
        return hide_name(name, &user);
    }
    std::borrow::Cow::Borrowed(name)
}

/// `PC\user` or `user`, when it is `user` (any case), with made-up names.
#[cfg_attr(not(debug_assertions), allow(dead_code))]
fn hide_name<'a>(name: &'a str, user: &str) -> std::borrow::Cow<'a, str> {
    let made_up = match name.rsplit_once('\\') {
        Some((_, n)) if n.eq_ignore_ascii_case(user) => r"PC\user",
        None if name.eq_ignore_ascii_case(user) => "user",
        _ => return std::borrow::Cow::Borrowed(name),
    };
    std::borrow::Cow::Borrowed(made_up)
}

/// A path as Preview lists it. Debug builds with ONLYCLEAN_HIDE_PROFILE set
/// (screenshots for the documentation) write the user's profile folder as
/// %USERPROFILE%, so no user name shows.
fn shown_path(path: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(debug_assertions)]
    if std::env::var_os("ONLYCLEAN_HIDE_PROFILE").is_some()
        && let Ok(profile) = std::env::var("USERPROFILE")
    {
        return hide_profile(path, &profile);
    }
    std::borrow::Cow::Borrowed(path)
}

/// `path` with a leading `profile` folder (any case) written as %USERPROFILE%.
#[cfg_attr(not(debug_assertions), allow(dead_code))]
fn hide_profile<'a>(path: &'a str, profile: &str) -> std::borrow::Cow<'a, str> {
    let profile = profile.trim_end_matches('\\');
    match path.get(..profile.len()) {
        Some(head)
            if !profile.is_empty()
                && head.eq_ignore_ascii_case(profile)
                && path[profile.len()..].starts_with('\\') =>
        {
            std::borrow::Cow::Owned(format!("%USERPROFILE%{}", &path[profile.len()..]))
        }
        _ => std::borrow::Cow::Borrowed(path),
    }
}

/// A category the run found nothing in, with nothing in use or failing.
fn is_empty_category(c: &CategoryReport) -> bool {
    c.files == 0 && c.bytes == 0 && c.locked_files == 0 && c.error_count == 0
}

/// Header click from Slint: a column index and a direction.
fn sort_by(column: i32, ascending: bool) -> Option<SortBy> {
    usize::try_from(column)
        .ok()
        .map(|column| SortBy { column, ascending })
}

fn directed(order: std::cmp::Ordering, sort: SortBy) -> std::cmp::Ordering {
    if sort.ascending {
        order
    } else {
        order.reverse()
    }
}

/// Sort key of a Preview column. A scan has no "Deleted" column.
fn category_key(c: &CategoryReport, column: usize, cleaned: bool) -> SortKey {
    let column = if !cleaned && column >= 3 {
        column + 1
    } else {
        column
    };
    match column {
        0 => SortKey::Text(onlyclean_core::category_name(&c.id, &c.name).to_lowercase()),
        1 => SortKey::Num(c.files),
        2 => SortKey::Num(c.bytes),
        3 => SortKey::Num(c.deleted_bytes),
        4 => SortKey::Num(c.locked_files),
        _ => SortKey::Num(c.error_count),
    }
}

/// Sort key of a History column: the time, not its text.
fn history_key(r: &RunSummary, column: usize) -> SortKey {
    match column {
        0 => SortKey::Num(r.started),
        1 => SortKey::Text(format!(
            "{}{}",
            r.trigger.label().to_lowercase(),
            r.cancelled
        )),
        2 => SortKey::Text(r.scope_label().to_lowercase()),
        3 => SortKey::Num(r.deleted_bytes),
        4 => SortKey::Num(r.deleted_files),
        _ => SortKey::Num(r.errors),
    }
}

/// Empty categories always last. Without a column picked: largest first (by
/// size, then file count). Stable, so equal categories keep the service's
/// order.
fn sort_categories(categories: &mut [CategoryReport], sort: Option<SortBy>, cleaned: bool) {
    match sort {
        None => categories.sort_by_key(|c| {
            (
                is_empty_category(c),
                std::cmp::Reverse(c.bytes),
                std::cmp::Reverse(c.files),
            )
        }),
        Some(s) => categories.sort_by(|a, b| {
            is_empty_category(a)
                .cmp(&is_empty_category(b))
                .then_with(|| {
                    directed(
                        category_key(a, s.column, cleaned).cmp(&category_key(b, s.column, cleaned)),
                        s,
                    )
                })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_is_outdated_when_a_clean_would_differ() {
        let config = Config::default();
        let scanned = onlyclean_i18n::with_lang(onlyclean_i18n::Lang::It, || cleaned_by(&config));
        onlyclean_i18n::with_lang(onlyclean_i18n::Lang::En, || {
            assert!(!is_outdated(Some(&scanned), &config), "language only");
        });
        assert!(is_outdated(None, &config), "the settings could not be read");

        let mut other = config.clone();
        other.triggers.low_disk_free_percent = Some(20);
        assert!(!is_outdated(Some(&scanned), &other), "schedule only");
        other.level = Level::Deep;
        assert!(is_outdated(Some(&scanned), &other));
        other.level = config.level;
        assert!(!is_outdated(Some(&scanned), &other), "changed back");
        other.custom_rules.push(CustomRule {
            name: "Logs".into(),
            path: r"D:\app\logs".into(),
            ..Default::default()
        });
        assert!(is_outdated(Some(&scanned), &other));
    }

    #[test]
    fn a_rule_read_back_unchanged_is_not_pending() {
        // An empty new rule and a stored one read back as they are.
        let empty = CustomRule::default();
        assert_eq!(as_edited(&empty), empty);
        let stored = CustomRule {
            name: "Logs".into(),
            path: r"D:\app\logs".into(),
            include: vec!["*.log".into(), "*.tmp".into()],
            min_age_days: 7,
            allow_users: true,
            ..Default::default()
        };
        assert_eq!(as_edited(&stored), stored);
        // allow_users means nothing for a per-user path: the editor drops it.
        let per_user = CustomRule {
            path: r"%LOCALAPPDATA%\x".into(),
            allow_users: true,
            ..Default::default()
        };
        assert!(!as_edited(&per_user).allow_users);
    }

    fn category(id: &str, files: u64, bytes: u64) -> CategoryReport {
        let mut c = CategoryReport::new(id, id);
        c.files = files;
        c.bytes = bytes;
        c
    }

    #[test]
    fn categories_largest_first_and_empty_last() {
        let mut list = vec![
            category("none", 0, 0),
            category("small", 3, 10),
            category("zero-bytes", 1, 0),
            category("big", 5, 1000),
            category("errors", 0, 0),
        ];
        list[4].error_count = 1;
        sort_categories(&mut list, None, false);
        let ids: Vec<&str> = list.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["big", "small", "zero-bytes", "errors", "none"]);
        assert!(is_empty_category(&list[4]));
        assert!(!is_empty_category(&list[3]));
    }

    #[test]
    fn profile_folder_hidden_only_at_the_start() {
        let profile = r"P:\Profiles\u1";
        assert_eq!(
            hide_profile(r"p:\profiles\U1\AppData\x.tmp", profile),
            r"%USERPROFILE%\AppData\x.tmp"
        );
        assert_eq!(
            hide_profile(r"P:\Profiles\u10\x", profile),
            r"P:\Profiles\u10\x"
        );
        assert_eq!(
            hide_profile(r"C:\Windows\Temp\x", profile),
            r"C:\Windows\Temp\x"
        );
        assert_eq!(hide_profile(r"P:\Pro", profile), r"P:\Pro");
    }

    #[test]
    fn account_names_hidden() {
        assert_eq!(hide_name(r"DESK\Anna", "anna"), r"PC\user");
        assert_eq!(hide_name("Anna", "anna"), "user");
        assert_eq!(hide_name("tutti gli utenti", "anna"), "tutti gli utenti");
    }

    #[test]
    fn file_lines_start_with_the_name() {
        let line = file_line(r"C:\Temp\a.log", 512);
        assert!(line.ends_with(r"a.log  ·  C:\Temp"), "{line}");
        assert!(!line.starts_with(' '), "{line}");
    }

    fn ids(list: &[CategoryReport]) -> Vec<&str> {
        list.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn categories_sort_on_numbers_not_on_text() {
        // As text "9.8 KB" > "10.0 MB" > "512 B"; as numbers it is the reverse.
        let mut list = vec![
            category("mb", 1, 10 << 20),
            category("none", 0, 0),
            category("kb", 50, 10_000),
            category("b", 2, 512),
        ];
        let by = |column, ascending| Some(SortBy { column, ascending });
        sort_categories(&mut list, by(2, true), false);
        assert_eq!(ids(&list), ["b", "kb", "mb", "none"]);
        sort_categories(&mut list, by(2, false), false);
        assert_eq!(ids(&list), ["mb", "kb", "b", "none"]);
        sort_categories(&mut list, by(1, false), false);
        assert_eq!(ids(&list), ["kb", "b", "mb", "none"]);

        // Column 3 is "In use" after a scan and "Deleted" after a clean.
        list[0].locked_files = 7;
        list[2].deleted_bytes = 99;
        sort_categories(&mut list, by(3, false), false);
        assert_eq!(list[0].locked_files, 7);
        sort_categories(&mut list, by(3, false), true);
        assert_eq!(list[0].deleted_bytes, 99);
    }

    #[test]
    fn history_sorts_on_numbers() {
        let run = |started, deleted_bytes| RunSummary {
            started,
            duration_ms: 0,
            trigger: onlyclean_ipc::Trigger::Manual,
            dry_run: false,
            scope: String::new(),
            files: 0,
            bytes: 0,
            deleted_files: 0,
            deleted_bytes,
            locked_files: 0,
            errors: 0,
            cancelled: false,
            sid: None,
        };
        let mut runs = [run(300, 512), run(100, 10 << 20), run(200, 10_000)];
        let s = SortBy {
            column: 3,
            ascending: false,
        };
        runs.sort_by(|a, b| directed(history_key(a, 3).cmp(&history_key(b, 3)), s));
        assert_eq!(runs.each_ref().map(|r| r.started), [100, 200, 300]);
        runs.sort_by_key(|r| history_key(r, 0));
        assert_eq!(runs.each_ref().map(|r| r.started), [100, 200, 300]);
    }

    #[test]
    fn only_a_finished_scan_is_complete() {
        let mut report = Report::default();
        assert!(is_complete(&Ok(Response::Report(report.clone()))));
        report.cancelled = true;
        assert!(!is_complete(&Ok(Response::Report(report))));
        assert!(!is_complete(&Ok(Response::Busy)));
        assert!(!is_complete(&Err(IpcError::NotRunning)));
    }

    #[test]
    fn low_disk_threshold() {
        assert!(is_low(9, 100, 10));
        assert!(!is_low(10, 100, 10));
        assert!(!is_low(500 << 30, 1000 << 30, 10));
        assert!(is_low(u64::MAX / 100, u64::MAX, 5));
    }

    fn entry(category: RegCategory, hive: Hive, key: &str) -> RegEntry {
        RegEntry {
            category,
            hive,
            key: key.into(),
            value: None,
            name: String::new(),
            reason: String::new(),
        }
    }

    #[test]
    fn whole_categories_go_by_name() {
        let proposed = vec![
            entry(RegCategory::SharedDlls, Hive::Hklm, "A"),
            entry(RegCategory::SharedDlls, Hive::Hklm, "B"),
            entry(RegCategory::AppPaths, Hive::Hklm, "C"),
            entry(RegCategory::AppPaths, Hive::Hklm, "D"),
            entry(RegCategory::Uninstall, Hive::Hklm, "E"),
            entry(RegCategory::Mru, Hive::Hkcu, "F"),
        ];
        // All SharedDLLs, one App Path, the only Uninstall entry, an HKCU one.
        let selected: Vec<RegEntry> = [0, 1, 2, 4, 5].map(|i| proposed[i].clone()).to_vec();
        let (ids, categories) = machine_selection(&proposed, &selected);
        assert_eq!(categories, [RegCategory::SharedDlls]);
        assert_eq!(ids, [r"HKLM\E", r"HKLM\C"]);

        let (ids, categories) = machine_selection(&proposed, &[]);
        assert!(ids.is_empty() && categories.is_empty());
    }

    #[test]
    fn elevated_outcome_names_the_backup() {
        onlyclean_i18n::set_current(onlyclean_i18n::Lang::It);
        let b = RegBackup {
            name: "registro-hklm-x.reg".into(),
            hive: Hive::Hklm,
            created: 1,
            entries: 7,
        };
        let ok = elevated_clean_outcome(Ok(()), Some(&b)).unwrap().unwrap();
        assert!(
            ok.contains("7 voci rimosse") && ok.contains(&b.name),
            "{ok}"
        );
        let none = elevated_clean_outcome(Ok(()), None).unwrap().unwrap();
        assert!(none.contains("nessuna voce"), "{none}");
        let one = RegBackup {
            entries: 1,
            ..b.clone()
        };
        let ok = elevated_clean_outcome(Ok(()), Some(&one)).unwrap().unwrap();
        assert!(ok.contains("1 voce rimossa,"), "{ok}");
        let err = elevated_clean_outcome(Err("errore".into()), Some(&b)).unwrap_err();
        assert!(err.starts_with("errore") && err.contains(&b.name), "{err}");
        assert_eq!(
            elevated_clean_outcome(Err("annullata".into()), None),
            Err("annullata".into())
        );
    }

    #[test]
    fn direct_outcome_counts_removed_failed_and_skipped() {
        onlyclean_i18n::set_current(onlyclean_i18n::Lang::It);
        let mut r = RegCleanResult {
            removed: vec!["a".into(), "b".into()],
            skipped: vec!["c".into()],
            backup: Some("registro-hklm-y.reg".into()),
            ..RegCleanResult::default()
        };
        let ok = machine_clean_outcome(&r).unwrap().unwrap();
        assert_eq!(
            ok,
            "Registro di sistema: 2 voci rimosse, 1 non più proposta, backup registro-hklm-y.reg."
        );
        r.failed = vec![("d".into(), "accesso negato".into())];
        let err = machine_clean_outcome(&r).unwrap_err();
        assert!(
            err.contains("1 non rimossa (") && err.contains("d: accesso negato"),
            "{err}"
        );
    }
}
