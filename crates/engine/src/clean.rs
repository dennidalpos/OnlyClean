//! Walks one root and counts or removes the files that match a filter.

use crate::browser::BrowserLock;
use crate::fsx;
use crate::handle::{self, Entry};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use onlyclean_core::{Action, CategoryReport, Filter, Progress};
use onlyclean_i18n::{Msg, t};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

const MAX_DEPTH: usize = 64;

/// How often a clean of a browser cache checks that the browser is still
/// closed.
pub(crate) const LOCK_CHECK_EVERY: Duration = Duration::from_millis(50);

/// Compiled include/exclude patterns.
pub struct Matcher {
    include_name: GlobSet,
    include_path: GlobSet,
    has_include: bool,
    exclude_name: GlobSet,
    exclude_path: GlobSet,
    /// A name kept only directly in the root, not deeper.
    keep_in_root: Option<&'static str>,
}

fn build(patterns: &[String]) -> Result<(GlobSet, GlobSet), Msg> {
    let mut names = GlobSetBuilder::new();
    let mut paths = GlobSetBuilder::new();
    for raw in patterns {
        let pattern = raw.trim().replace('\\', "/");
        if pattern.is_empty() {
            continue;
        }
        let glob = GlobBuilder::new(&pattern)
            .case_insensitive(true)
            .literal_separator(true)
            .build()
            .map_err(|e| {
                Msg::new(|| {
                    t!(
                        "schema non valido \"{raw}\": {e}",
                        "invalid pattern \"{raw}\": {e}"
                    )
                })
            })?;
        if pattern.contains('/') {
            paths.add(glob)
        } else {
            names.add(glob)
        };
    }
    let names = names.build().map_err(|e| Msg::from(e.to_string()))?;
    let paths = paths.build().map_err(|e| Msg::from(e.to_string()))?;
    Ok((names, paths))
}

impl Matcher {
    pub fn new(filter: &Filter) -> Result<Matcher, Msg> {
        let (include_name, include_path) = build(&filter.include)?;
        let (exclude_name, exclude_path) = build(&filter.exclude)?;
        Ok(Matcher {
            has_include: !filter.include.iter().all(|p| p.trim().is_empty()),
            include_name,
            include_path,
            exclude_name,
            exclude_path,
            keep_in_root: None,
        })
    }

    /// Keeps the file `name` of the root itself; the same name further down
    /// follows the filter.
    pub fn keep_in_root(mut self, name: &'static str) -> Matcher {
        self.keep_in_root = Some(name);
        self
    }

    /// `rel` uses `/` separators and is relative to the root.
    pub fn excluded(&self, name: &str, rel: &str) -> bool {
        self.exclude_name.is_match(name)
            || self.exclude_path.is_match(rel)
            || self
                .keep_in_root
                .is_some_and(|kept| rel.eq_ignore_ascii_case(kept))
    }

    pub fn included(&self, name: &str, rel: &str) -> bool {
        !self.has_include || self.include_name.is_match(name) || self.include_path.is_match(rel)
    }
}

pub struct RunOptions {
    pub dry_run: bool,
    pub schedule_locked_on_reboot: bool,
    /// The run stops as soon as any of these is true.
    pub cancel: Vec<Arc<AtomicBool>>,
    /// Clean a logged-on user's folders with their token (LocalSystem only).
    pub impersonate_users: bool,
    pub ticker: Option<Ticker>,
}

impl RunOptions {
    pub fn cancelled(&self) -> bool {
        self.cancel.iter().any(|c| c.load(Ordering::Relaxed))
    }

    /// Acts as the user `sid` until the result is dropped, when enabled and
    /// that user is logged on.
    pub fn as_user(&self, sid: Option<&str>) -> Option<crate::impersonate::AsUser> {
        if !self.impersonate_users {
            return None;
        }
        crate::impersonate::as_user(sid?)
    }
}

/// Receives the progress of a run.
pub type ProgressFn = Arc<dyn Fn(&Progress) + Send + Sync>;

/// How often progress is reported while a category runs.
const TICK_EVERY: Duration = Duration::from_millis(250);

/// Sends [`Progress`] at the start of each category and at most every
/// [`TICK_EVERY`] while it runs. Single-threaded, like the walk.
pub struct Ticker {
    send: ProgressFn,
    count: usize,
    index: Cell<usize>,
    /// Id and name of the current category.
    category: RefCell<(String, String)>,
    /// Totals of the categories already finished.
    done: Cell<(u64, u64, u64, u64)>,
    last: Cell<Instant>,
}

impl Ticker {
    pub fn new(send: ProgressFn, count: usize) -> Ticker {
        Ticker {
            send,
            count,
            index: Cell::new(0),
            category: RefCell::new((String::new(), String::new())),
            done: Cell::new((0, 0, 0, 0)),
            last: Cell::new(Instant::now()),
        }
    }

    /// A new category starts (`index` is 1-based).
    pub fn start(&self, index: usize, id: &str, name: &str) {
        self.index.set(index);
        *self.category.borrow_mut() = (id.to_string(), name.to_string());
        self.emit(&CategoryReport::default());
    }

    /// The current category ended with these totals.
    pub fn finish(&self, cat: &CategoryReport) {
        let (f, b, df, db) = self.done.get();
        self.done.set((
            f + cat.files,
            b + cat.bytes,
            df + cat.deleted_files,
            db + cat.deleted_bytes,
        ));
    }

    /// Called often inside a category: sends only when it is time.
    pub fn tick(&self, cat: &CategoryReport) {
        if self.last.get().elapsed() >= TICK_EVERY {
            self.emit(cat);
        }
    }

    fn emit(&self, cat: &CategoryReport) {
        let (f, b, df, db) = self.done.get();
        let (category_id, category) = self.category.borrow().clone();
        (self.send)(&Progress {
            category,
            category_id,
            index: self.index.get(),
            count: self.count,
            files: f + cat.files,
            bytes: b + cat.bytes,
            deleted_files: df + cat.deleted_files,
            deleted_bytes: db + cat.deleted_bytes,
        });
        self.last.set(Instant::now());
    }
}

struct Walk<'a> {
    filter: &'a Filter,
    matcher: &'a Matcher,
    action: Action,
    opts: &'a RunOptions,
    min_age: Duration,
    now: SystemTime,
    report: &'a mut CategoryReport,
    /// A delete at restart was already refused in this root (said once).
    reboot_refused: bool,
    /// The browser that owns this root, when there is one.
    browser: Option<&'a BrowserLock>,
    browser_checked: Instant,
    /// That browser is running: the walk stops.
    browser_open: bool,
}

/// Newest of creation and modification time: an old file freshly extracted
/// into Temp keeps its old mtime but has a new creation time.
fn age(entry: &Entry, now: SystemTime) -> Duration {
    now.duration_since(entry.created.max(entry.modified))
        .unwrap_or(Duration::ZERO)
}

pub(crate) fn is_locked(e: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION, ERROR_USER_MAPPED_FILE
    matches!(e.raw_os_error(), Some(32 | 33 | 1224))
}

/// Already deleted, but a program still holds it open: it goes away when that
/// program closes it.
fn delete_pending(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_DELETE_PENDING as i32)
}

fn vanished(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

#[cfg(test)]
type DeleteHook = Box<dyn FnMut(&Path)>;

#[cfg(test)]
thread_local! {
    /// Called just before each deletion, to simulate a user swapping a
    /// folder for a junction at the worst moment.
    pub static BEFORE_DELETE: RefCell<Option<DeleteHook>> = RefCell::new(None);
}

impl<'a> Walk<'a> {
    fn new(
        filter: &'a Filter,
        matcher: &'a Matcher,
        action: Action,
        opts: &'a RunOptions,
        report: &'a mut CategoryReport,
        browser: Option<&'a BrowserLock>,
    ) -> Walk<'a> {
        Walk {
            filter,
            matcher,
            action,
            opts,
            min_age: Duration::from_secs(filter.min_age_hours.saturating_mul(3600)),
            now: SystemTime::now(),
            report,
            reboot_refused: false,
            browser,
            browser_checked: Instant::now(),
            browser_open: false,
        }
    }

    /// Every folder is listed from a verified handle and every deletion goes
    /// through one (see [`handle`]): a path swapped for a link meanwhile is
    /// refused, never followed.
    fn dir(&mut self, dir: &Path, rel: &str, depth: usize) {
        let mut entries = match handle::list_dir(dir) {
            Ok(e) => e,
            Err(e) if vanished(&e) || delete_pending(&e) => return,
            Err(e) => {
                return self
                    .report
                    .error(Msg::new(|| format!("{}: {e}", dir.display())));
            }
        };
        if self.browser.is_some() {
            // The index first: if the browser starts halfway, without it the
            // browser makes a new cache instead of using one with missing
            // files.
            entries.sort_by_key(|e| e.name != "index");
        }
        for entry in entries {
            if self.opts.cancelled() || self.browser_started() {
                return;
            }
            if entry.is_link() {
                continue;
            }
            let child_rel = if rel.is_empty() {
                entry.name.clone()
            } else {
                format!("{rel}/{}", entry.name)
            };
            if self.matcher.excluded(&entry.name, &child_rel) {
                continue;
            }
            let path = dir.join(&entry.name);
            if entry.is_dir() {
                if self.filter.recursive && depth < MAX_DEPTH {
                    self.dir(&path, &child_rel, depth + 1);
                    self.maybe_remove_dir(&path, &entry);
                }
            } else {
                self.file(&path, &child_rel, &entry);
            }
        }
    }

    /// True once the browser that owns this root is running.
    fn browser_started(&mut self) -> bool {
        if let Some(browser) = self.browser
            && !self.browser_open
            && self.browser_checked.elapsed() >= LOCK_CHECK_EVERY
        {
            self.browser_open = browser.held();
            self.browser_checked = Instant::now();
        }
        self.browser_open
    }

    fn file(&mut self, path: &Path, rel: &str, entry: &Entry) {
        if !self.matcher.included(&entry.name, rel)
            || entry.size < self.filter.min_size_bytes
            || age(entry, self.now) < self.min_age
        {
            return;
        }
        let size = entry.size;
        self.report.files += 1;
        self.report.bytes += size;
        self.report
            .consider_largest(&path.display().to_string(), size);
        self.remove(path, size);
        if let Some(ticker) = &self.opts.ticker {
            ticker.tick(self.report);
        }
    }

    fn remove(&mut self, path: &Path, size: u64) {
        if self.opts.dry_run {
            return;
        }
        #[cfg(test)]
        BEFORE_DELETE.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook(path);
            }
        });
        let result = match self.action {
            Action::ReportOnly => return,
            Action::RecycleBin => crate::recycle::send_to_recycle_bin(path),
            Action::Delete => handle::delete(path, false),
        };
        match result {
            Ok(()) => {
                self.report.deleted_files += 1;
                self.report.deleted_bytes += size;
            }
            Err(e) if vanished(&e) => {}
            // In use, but there is nothing left to schedule at restart.
            Err(e) if delete_pending(&e) => self.report.locked_files += 1,
            Err(e) if is_locked(&e) => {
                self.report.locked_files += 1;
                if self.opts.schedule_locked_on_reboot && self.action == Action::Delete {
                    // The restart deletes by path: only where no ordinary
                    // user can swap a folder of that path for a link.
                    if fsx::replaceable_by_users(path) {
                        if !self.reboot_refused {
                            self.reboot_refused = true;
                            self.report.error(Msg::new(|| {
                                t!(
                                    "{}: eliminazione al riavvio non pianificata, la cartella è \
                                 modificabile da utenti non amministratori",
                                    "{}: deletion at restart not scheduled, the folder can be \
                                 changed by non-administrators",
                                    path.display()
                                )
                            }));
                        }
                        return;
                    }
                    match fsx::delete_on_reboot(path) {
                        Ok(()) => self.report.scheduled_on_reboot += 1,
                        Err(e) => self.report.error(Msg::new(|| {
                            t!(
                                "{}: pianificazione al riavvio: {e}",
                                "{}: scheduling at restart: {e}",
                                path.display()
                            )
                        })),
                    }
                }
            }
            Err(e) => self
                .report
                .error(Msg::new(|| format!("{}: {e}", path.display()))),
        }
    }

    fn maybe_remove_dir(&mut self, dir: &Path, entry: &Entry) {
        if !self.filter.remove_empty_dirs || self.opts.dry_run || self.action != Action::Delete {
            return;
        }
        // Creation time only: deleting the content just updated the mtime.
        let old_enough = self
            .now
            .duration_since(entry.created)
            .unwrap_or(Duration::ZERO)
            >= self.min_age;
        // Deleting a folder only succeeds when it is empty.
        if old_enough && handle::delete(dir, true).is_ok() {
            self.report.removed_dirs += 1;
        }
    }
}

/// Scans (dry run) or cleans one already-guarded root. `root` must be the
/// canonical path returned by the guard: everything below it is checked
/// against it.
pub fn process_root(
    root: &Path,
    filter: &Filter,
    matcher: &Matcher,
    action: Action,
    opts: &RunOptions,
    report: &mut CategoryReport,
) {
    process_browser_root(root, filter, matcher, action, opts, report, None);
}

/// Scans or cleans one file whose folder is not a root. `file` must come
/// from [`crate::guard::Guard::check_file`]. The folder is listed from a
/// verified handle, as in a walk, and nothing else in it is touched. Returns
/// false when the file is not there or is a link.
pub fn process_file(
    file: &Path,
    filter: &Filter,
    matcher: &Matcher,
    action: Action,
    opts: &RunOptions,
    report: &mut CategoryReport,
) -> bool {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name().and_then(|n| n.to_str())) else {
        return false;
    };
    let entries = match handle::list_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            report.error(Msg::new(|| format!("{}: {e}", dir.display())));
            return false;
        }
    };
    let Some(entry) = entries
        .into_iter()
        .find(|e| e.name.eq_ignore_ascii_case(name) && !e.is_dir() && !e.is_link())
    else {
        return false;
    };
    let mut walk = Walk::new(filter, matcher, action, opts, report, None);
    walk.file(&dir.join(&entry.name), &entry.name, &entry);
    true
}

/// [`process_root`] for a folder that may belong to a browser: nothing is
/// touched while it runs, and the walk stops if it starts meanwhile. Returns
/// true when the browser was running.
pub fn process_browser_root(
    root: &Path,
    filter: &Filter,
    matcher: &Matcher,
    action: Action,
    opts: &RunOptions,
    report: &mut CategoryReport,
    browser: Option<&BrowserLock>,
) -> bool {
    if browser.is_some_and(BrowserLock::held) {
        return true;
    }
    let mut walk = Walk::new(filter, matcher, action, opts, report, browser);
    walk.dir(root, "", 0);
    walk.browser_open
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        fs::create_dir_all(r.join("sub/deeper")).unwrap();
        fs::create_dir_all(r.join("keep")).unwrap();
        fs::create_dir_all(r.join("empty")).unwrap();
        fs::write(r.join("a.tmp"), vec![0u8; 100]).unwrap();
        fs::write(r.join("b.log"), vec![0u8; 10]).unwrap();
        fs::write(r.join("sub/c.tmp"), vec![0u8; 1000]).unwrap();
        fs::write(r.join("sub/deeper/d.TMP"), vec![0u8; 5]).unwrap();
        fs::write(r.join("keep/e.tmp"), vec![0u8; 7]).unwrap();
        t
    }

    /// The walk expects the canonical root the guard returns (the temp
    /// folder may be written with 8.3 names, e.g. on CI runners).
    fn canonical(p: &Path) -> std::path::PathBuf {
        dunce::canonicalize(p).unwrap()
    }

    fn run(root: &Path, filter: &Filter, action: Action, dry_run: bool) -> CategoryReport {
        let root = &canonical(root);
        let m = Matcher::new(filter).unwrap();
        let mut r = CategoryReport::new("t", "t");
        let opts = RunOptions {
            dry_run,
            schedule_locked_on_reboot: false,
            impersonate_users: false,
            cancel: Vec::new(),
            ticker: None,
        };
        process_root(root, filter, &m, action, &opts, &mut r);
        r
    }

    #[test]
    fn ticker_reports_categories_and_running_totals() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<Progress>::new()));
        let sink = Arc::clone(&seen);
        let t = Ticker::new(
            Arc::new(move |p: &Progress| sink.lock().unwrap().push(p.clone())),
            2,
        );
        t.start(1, "a", "a");
        let cat = CategoryReport {
            files: 3,
            bytes: 30,
            ..CategoryReport::default()
        };
        t.tick(&cat); // too soon: not sent
        t.finish(&cat);
        t.start(2, "b", "b");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].category, "b");
        assert_eq!((seen[1].index, seen[1].count), (2, 2));
        assert_eq!((seen[1].files, seen[1].bytes), (3, 30));
        assert!((seen[1].fraction() - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn cancel_stops_before_deleting() {
        let t = tree();
        let m = Matcher::new(&Filter::default()).unwrap();
        let mut r = CategoryReport::new("t", "t");
        let opts = RunOptions {
            dry_run: false,
            schedule_locked_on_reboot: false,
            impersonate_users: false,
            cancel: vec![
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(true)),
            ],
            ticker: None,
        };
        process_root(
            &canonical(t.path()),
            &Filter::default(),
            &m,
            Action::Delete,
            &opts,
            &mut r,
        );
        assert_eq!(r.deleted_files, 0);
        assert!(t.path().join("a.tmp").exists());
    }

    /// Only the named file goes, whatever else its folder holds; a link in
    /// its place is left alone with what it leads to.
    #[test]
    fn a_single_file_is_cleaned_alone() {
        let t = tempfile::tempdir().unwrap();
        let r = canonical(t.path());
        fs::write(r.join("Memory.dmp"), vec![0u8; 100]).unwrap();
        fs::write(r.join("other.dmp"), b"x").unwrap();
        let filter = Filter {
            include: vec!["*.dmp".into()],
            ..Filter::default()
        };
        let m = Matcher::new(&filter).unwrap();
        let go = |dry_run: bool| {
            let mut report = CategoryReport::new("t", "t");
            let opts = RunOptions {
                dry_run,
                schedule_locked_on_reboot: false,
                impersonate_users: false,
                cancel: Vec::new(),
                ticker: None,
            };
            let file = r.join("MEMORY.DMP");
            let found = process_file(&file, &filter, &m, Action::Delete, &opts, &mut report);
            (found, report)
        };
        let (found, report) = go(true);
        assert!(found && r.join("Memory.dmp").exists());
        assert_eq!((report.files, report.bytes), (1, 100));
        let (_, report) = go(false);
        assert_eq!(report.deleted_files, 1, "{report:?}");
        assert!(!r.join("Memory.dmp").exists() && r.join("other.dmp").exists());
        // Gone: nothing to do and no error.
        let (found, report) = go(false);
        assert!(!found && report.errors.is_empty());

        fs::create_dir(r.join("target")).unwrap();
        fs::write(r.join("target/keep.dmp"), b"x").unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(r.join("MEMORY.DMP"))
            .arg(r.join("target"))
            .output()
            .unwrap();
        assert!(ok.status.success());
        let (found, report) = go(false);
        assert!(!found && report.files == 0);
        assert!(r.join("MEMORY.DMP").exists() && r.join("target/keep.dmp").exists());
    }

    /// The names found in the real folders of OneDrive and Google Drive.
    #[test]
    fn cloud_logs_leave_keys_and_databases() {
        let p = onlyclean_core::builtin_providers()
            .into_iter()
            .find(|p| p.id == "cloud_logs")
            .unwrap();
        let m = Matcher::new(&p.filter).unwrap();
        for name in [
            "SyncEngine-2026-01-01.0101.1.1.odl",
            "SyncEngine-2026-01-01.0101.1.1.odlgz",
            "SyncEngine-2026-01-01.0101.1.1.aodl",
            "Install.log",
            "structured_log_global",
            "drive_fs_1.txt",
        ] {
            assert!(m.included(name, &format!("Common/{name}")), "{name}");
        }
        for name in [
            "general.keystore",
            "SubmissionPayload.json",
            "telemetry-dll-ramp-value.txt",
            "microsoftNucleusTelemetryCache.otc",
            "microsoftNucleusTelemetryCache.otc-shm",
            "microsoftNucleusTelemetryCache.otc-wal",
        ] {
            assert!(!m.included(name, &format!("Common/{name}")), "{name}");
        }
    }

    #[test]
    fn dry_run_counts_without_deleting() {
        let t = tree();
        let r = run(t.path(), &Filter::default(), Action::Delete, true);
        assert_eq!(r.files, 5);
        assert_eq!(r.bytes, 1122);
        assert_eq!(r.deleted_files, 0);
        assert!(t.path().join("a.tmp").exists());
        assert_eq!(r.largest[0].1, 1000);
    }

    #[test]
    fn include_exclude_and_case() {
        let t = tree();
        let f = Filter {
            include: vec!["*.tmp".into()],
            exclude: vec!["keep".into()],
            ..Filter::default()
        };
        let r = run(t.path(), &f, Action::Delete, false);
        assert_eq!(r.deleted_files, 3, "a.tmp, sub/c.tmp, sub/deeper/d.TMP");
        assert!(t.path().join("b.log").exists());
        assert!(t.path().join("keep/e.tmp").exists());
    }

    #[test]
    fn path_patterns_and_non_recursive() {
        let t = tree();
        let f = Filter {
            include: vec![r"sub\*.tmp".into()],
            ..Filter::default()
        };
        assert_eq!(run(t.path(), &f, Action::ReportOnly, false).files, 1);
        let f = Filter {
            recursive: false,
            ..Filter::default()
        };
        assert_eq!(run(t.path(), &f, Action::ReportOnly, false).files, 2);
    }

    #[test]
    fn report_only_never_deletes() {
        let t = tree();
        let r = run(t.path(), &Filter::default(), Action::ReportOnly, false);
        assert_eq!(r.files, 5);
        assert_eq!(r.deleted_files, 0);
        assert!(t.path().join("sub/c.tmp").exists());
    }

    #[test]
    fn min_age_and_size() {
        let t = tree();
        let f = Filter {
            min_age_hours: 1,
            ..Filter::default()
        };
        assert_eq!(
            run(t.path(), &f, Action::Delete, false).files,
            0,
            "files just created are too young"
        );
        let f = Filter {
            min_size_bytes: 100,
            ..Filter::default()
        };
        assert_eq!(run(t.path(), &f, Action::Delete, true).files, 2);
    }

    #[test]
    fn removes_empty_dirs_but_never_root() {
        let t = tree();
        let f = Filter {
            remove_empty_dirs: true,
            ..Filter::default()
        };
        let r = run(t.path(), &f, Action::Delete, false);
        assert_eq!(r.deleted_files, 5);
        assert_eq!(r.removed_dirs, 4, "sub, sub/deeper, keep, empty");
        assert!(t.path().exists());
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0);
    }

    /// Beyond 260 characters, or with a dot at the end, Windows finds a path
    /// only in its `\\?\` form.
    #[test]
    fn long_and_odd_names_are_cleaned() {
        let t = tempfile::tempdir().unwrap();
        // std and the verbatim form, to create what the engine must find.
        let base = fs::canonicalize(t.path()).unwrap();
        let short = base.join("d".repeat(100));
        let deep = base
            .join("e".repeat(120))
            .join("g".repeat(120))
            .join("h".repeat(60));
        fs::create_dir_all(&short).unwrap();
        fs::create_dir_all(&deep).unwrap();
        fs::write(short.join("f".repeat(200)), b"12345").unwrap();
        fs::write(deep.join("x.tmp"), b"12345").unwrap();
        fs::write(base.join("odd."), b"12345").unwrap();
        // A sibling that the name without its dot would hit.
        fs::write(base.join("odd"), b"12345").unwrap();
        let f = Filter {
            remove_empty_dirs: true,
            ..Filter::default()
        };
        assert_eq!(run(t.path(), &f, Action::Delete, true).files, 4);
        let r = run(t.path(), &f, Action::Delete, false);
        assert_eq!(r.error_count, 0, "{:?}", r.errors);
        assert_eq!((r.files, r.deleted_files, r.removed_dirs), (4, 4, 4));
        assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
    }

    #[test]
    fn locked_files_are_skipped() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tree();
        // Open without FILE_SHARE_DELETE so deletion fails with a sharing violation.
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(t.path().join("a.tmp"))
            .unwrap();
        let r = run(t.path(), &Filter::default(), Action::Delete, false);
        assert_eq!(r.locked_files, 1);
        assert_eq!(r.deleted_files, 4);
        assert!(t.path().join("a.tmp").exists());
    }

    /// A view of a file, kept after its handles are closed, as Explorer does
    /// with its thumbnail caches.
    struct Mapped(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS);

    impl Mapped {
        /// `kind`: 0 for plain data, `SEC_IMAGE` as for a running program.
        fn new(path: &Path, kind: u32) -> Mapped {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Memory::{
                CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY,
            };
            let file = fs::File::open(path).unwrap();
            // SAFETY: valid file handle; the mapping handle is closed once,
            // the view stays valid until `UnmapViewOfFile`.
            unsafe {
                let mapping = CreateFileMappingW(
                    file.as_raw_handle(),
                    std::ptr::null(),
                    PAGE_READONLY | kind,
                    0,
                    0,
                    std::ptr::null(),
                );
                assert!(!mapping.is_null(), "{}", std::io::Error::last_os_error());
                let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
                let error = std::io::Error::last_os_error();
                CloseHandle(mapping);
                assert!(!view.Value.is_null(), "{error}");
                Mapped(view)
            }
        }
    }

    impl Drop for Mapped {
        fn drop(&mut self) {
            // SAFETY: a view from MapViewOfFile, unmapped once.
            unsafe { windows_sys::Win32::System::Memory::UnmapViewOfFile(self.0) };
        }
    }

    fn set_readonly(path: &Path) {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn mapped_files_are_in_use_until_unmapped() {
        use windows_sys::Win32::System::Memory::SEC_IMAGE;
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("thumbcache.db");
        let read_only = t.path().join("readonly.db");
        let program = t.path().join("program.exe");
        fs::write(&data, vec![1u8; 5000]).unwrap();
        fs::write(&read_only, vec![1u8; 5000]).unwrap();
        set_readonly(&read_only);
        let windir = std::env::var_os("WINDIR").unwrap();
        fs::copy(Path::new(&windir).join(r"System32\cmd.exe"), &program).unwrap();

        let views = [
            Mapped::new(&data, 0),
            Mapped::new(&read_only, 0),
            Mapped::new(&program, SEC_IMAGE),
        ];
        let r = run(t.path(), &Filter::default(), Action::Delete, false);
        assert_eq!(r.error_count, 0, "{:?}", r.errors);
        assert_eq!((r.locked_files, r.deleted_files), (3, 0));
        assert!(data.exists() && program.exists());
        assert!(
            fs::metadata(&read_only).unwrap().permissions().readonly(),
            "the attribute is still there"
        );

        drop(views);
        let r = run(t.path(), &Filter::default(), Action::Delete, false);
        assert_eq!(r.error_count, 0, "{:?}", r.errors);
        assert_eq!((r.locked_files, r.deleted_files), (0, 3));
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0);
    }

    #[test]
    fn deleted_files_still_open_are_in_use() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("thumbcache_32.db");
        fs::write(&path, b"x").unwrap();
        // Shares deletion, as Explorer does.
        let open = fs::File::open(&path).unwrap();
        let r = run(t.path(), &Filter::default(), Action::Delete, false);
        assert_eq!((r.deleted_files, r.error_count), (1, 0), "{:?}", r.errors);

        // Still listed, no longer openable. Nothing to schedule at restart:
        // in this folder that would be an error.
        let filter = Filter::default();
        let mut r = CategoryReport::new("t", "t");
        let opts = RunOptions {
            dry_run: false,
            schedule_locked_on_reboot: true,
            impersonate_users: false,
            cancel: Vec::new(),
            ticker: None,
        };
        process_root(
            &canonical(t.path()),
            &filter,
            &Matcher::new(&filter).unwrap(),
            Action::Delete,
            &opts,
            &mut r,
        );
        assert_eq!(r.error_count, 0, "{:?}", r.errors);
        assert_eq!((r.locked_files, r.deleted_files), (1, 0));
        assert_eq!(r.scheduled_on_reboot, 0);

        drop(open);
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0);
    }

    /// Rights denied to everyone on a path, given back on drop so the temp
    /// folder can be removed even when the test fails.
    struct Denied<'a>(&'a Path);

    impl Denied<'_> {
        fn new<'a>(path: &'a Path, rights: &str) -> Denied<'a> {
            let denied = Denied(path);
            assert!(denied.icacls(&["/deny", &format!("*S-1-1-0:({rights})")]));
            denied
        }

        fn icacls(&self, args: &[&str]) -> bool {
            let windir = std::env::var_os("WINDIR").unwrap();
            std::process::Command::new(Path::new(&windir).join(r"System32\icacls.exe"))
                .arg(self.0)
                .args(args)
                .output()
                .is_ok_and(|o| o.status.success())
        }
    }

    impl Drop for Denied<'_> {
        fn drop(&mut self) {
            self.icacls(&["/remove:d", "*S-1-1-0"]);
        }
    }

    #[test]
    fn denied_files_are_errors_not_in_use() {
        let t = tempfile::tempdir().unwrap();
        let no_delete = t.path().join("no-delete.tmp");
        let no_attributes = t.path().join("no-attributes.tmp");
        fs::write(&no_delete, b"x").unwrap();
        fs::write(&no_attributes, b"x").unwrap();
        set_readonly(&no_attributes);
        // The folder's "delete child" right would allow the deletion too.
        let _folder = Denied::new(t.path(), "DC");
        let _file = Denied::new(&no_delete, "DE");
        // Deletable, but Windows ignores its read-only attribute only for
        // who may change it.
        let _attributes = Denied::new(&no_attributes, "WA");
        let r = run(t.path(), &Filter::default(), Action::Delete, false);
        assert_eq!((r.locked_files, r.deleted_files), (0, 0));
        assert_eq!(r.error_count, 2, "{:?}", r.errors);
        assert!(
            r.errors.iter().all(|e| e.contains("os error 5")),
            "{:?}",
            r.errors
        );
        assert!(no_delete.exists() && no_attributes.exists());
    }

    /// Being unable to change attributes only matters for a read-only file.
    #[test]
    fn files_without_the_attribute_right_are_deleted() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("a.tmp");
        fs::write(&file, b"x").unwrap();
        let _attributes = Denied::new(&file, "WA");
        let r = run(t.path(), &Filter::default(), Action::Delete, false);
        assert_eq!(r.error_count, 0, "{:?}", r.errors);
        assert_eq!(r.deleted_files, 1);
        assert!(!file.exists());
    }

    /// A hard link planted in a cleaned folder: only that name goes, the file
    /// stays read-only under its other name.
    #[test]
    fn read_only_hard_links_keep_the_attribute() {
        let outside = tempfile::tempdir().unwrap();
        let t = tempfile::tempdir().unwrap();
        let (target, link) = (outside.path().join("target"), t.path().join("link.tmp"));
        fs::write(&target, b"x").unwrap();
        set_readonly(&target);
        fs::hard_link(&target, &link).unwrap();
        // Also while the file is mapped, when nothing can be deleted.
        let view = Mapped::new(&target, 0);
        let r = run(t.path(), &Filter::default(), Action::Delete, false);
        assert_eq!(r.error_count, 0, "{:?}", r.errors);
        assert_eq!(r.locked_files + r.deleted_files, 1);
        assert!(fs::metadata(&target).unwrap().permissions().readonly());
        drop(view);
        run(t.path(), &Filter::default(), Action::Delete, false);
        assert!(!link.exists());
        assert!(fs::metadata(&target).unwrap().permissions().readonly());
    }

    #[test]
    fn does_not_follow_junctions() {
        let outside = tree();
        let t = tempfile::tempdir().unwrap();
        let link = t.path().join("link");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(outside.path())
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            return; // mklink unavailable: nothing to test here.
        }
        let r = run(
            t.path(),
            &Filter {
                remove_empty_dirs: true,
                ..Filter::default()
            },
            Action::Delete,
            false,
        );
        assert_eq!(r.files, 0);
        assert!(outside.path().join("a.tmp").exists());
        assert!(link.exists(), "the junction itself is left alone");
    }

    #[test]
    fn read_only_files_are_deleted() {
        let t = tree();
        let file = t.path().join("a.tmp");
        set_readonly(&file);
        let r = run(t.path(), &Filter::default(), Action::Delete, false);
        assert_eq!(r.deleted_files, 5);
        assert!(!file.exists());
    }

    /// A user swaps a folder for a junction between the listing and the
    /// deletion: nothing outside the root may be touched.
    #[test]
    fn folder_swapped_for_a_junction_is_not_followed() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("victim.tmp"), b"x").unwrap();
        let t = tempfile::tempdir().unwrap();
        let x = t.path().join("x");
        fs::create_dir(&x).unwrap();
        fs::write(x.join("victim.tmp"), b"x").unwrap();
        let (moved_to, target) = (t.path().join("x-old"), outside.path().to_path_buf());
        let x_hook = x.clone();
        BEFORE_DELETE.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |path: &Path| {
                if path.ends_with(r"x\victim.tmp") && !moved_to.exists() {
                    fs::rename(&x_hook, &moved_to).unwrap();
                    let ok = std::process::Command::new("cmd")
                        .args(["/C", "mklink", "/J"])
                        .arg(&x_hook)
                        .arg(&target)
                        .output()
                        .unwrap()
                        .status
                        .success();
                    assert!(ok, "mklink /J");
                }
            }))
        });
        let r = run(
            t.path(),
            &Filter {
                remove_empty_dirs: true,
                ..Filter::default()
            },
            Action::Delete,
            false,
        );
        BEFORE_DELETE.with(|h| h.borrow_mut().take());
        assert!(
            outside.path().join("victim.tmp").exists(),
            "outside file kept"
        );
        assert_eq!(r.deleted_files, 0);
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("cambiato") || e.contains("changed")),
            "{:?}",
            r.errors
        );
        assert!(x.exists(), "the junction itself is left alone");
    }
}
