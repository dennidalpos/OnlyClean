//! Walks one root and counts or removes the files that match a filter.

use crate::fsx;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use onlyclean_core::{Action, CategoryReport, Filter, Progress};
use std::cell::{Cell, RefCell};
use std::fs::Metadata;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

const MAX_DEPTH: usize = 64;

/// Compiled include/exclude patterns.
pub struct Matcher {
    include_name: GlobSet,
    include_path: GlobSet,
    has_include: bool,
    exclude_name: GlobSet,
    exclude_path: GlobSet,
}

fn build(patterns: &[String]) -> Result<(GlobSet, GlobSet), String> {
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
            .map_err(|e| format!("schema non valido \"{raw}\": {e}"))?;
        if pattern.contains('/') {
            paths.add(glob)
        } else {
            names.add(glob)
        };
    }
    let names = names.build().map_err(|e| e.to_string())?;
    let paths = paths.build().map_err(|e| e.to_string())?;
    Ok((names, paths))
}

impl Matcher {
    pub fn new(filter: &Filter) -> Result<Matcher, String> {
        let (include_name, include_path) = build(&filter.include)?;
        let (exclude_name, exclude_path) = build(&filter.exclude)?;
        Ok(Matcher {
            has_include: !filter.include.iter().all(|p| p.trim().is_empty()),
            include_name,
            include_path,
            exclude_name,
            exclude_path,
        })
    }

    /// `rel` uses `/` separators and is relative to the root.
    pub fn excluded(&self, name: &str, rel: &str) -> bool {
        self.exclude_name.is_match(name) || self.exclude_path.is_match(rel)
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
    pub ticker: Option<Ticker>,
}

impl RunOptions {
    pub fn cancelled(&self) -> bool {
        self.cancel.iter().any(|c| c.load(Ordering::Relaxed))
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
    category: RefCell<String>,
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
            category: RefCell::new(String::new()),
            done: Cell::new((0, 0, 0, 0)),
            last: Cell::new(Instant::now()),
        }
    }

    /// A new category starts (`index` is 1-based).
    pub fn start(&self, index: usize, name: &str) {
        self.index.set(index);
        *self.category.borrow_mut() = name.to_string();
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
        (self.send)(&Progress {
            category: self.category.borrow().clone(),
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
}

/// Newest of creation and modification time: an old file freshly extracted
/// into Temp keeps its old mtime but has a new creation time.
fn age(meta: &Metadata, now: SystemTime) -> Duration {
    let newest = [meta.created().ok(), meta.modified().ok()]
        .into_iter()
        .flatten()
        .max();
    newest
        .and_then(|t| now.duration_since(t).ok())
        .unwrap_or(Duration::ZERO)
}

fn is_locked(e: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION, ERROR_USER_MAPPED_FILE
    matches!(e.raw_os_error(), Some(32 | 33 | 1224))
}

fn vanished(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

impl Walk<'_> {
    fn dir(&mut self, dir: &Path, rel: &str, depth: usize) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if vanished(&e) => return,
            Err(e) => return self.report.error(format!("{}: {e}", dir.display())),
        };
        for entry in entries {
            if self.opts.cancelled() {
                return;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    self.report.error(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            // DirEntry::metadata does not follow links on Windows.
            let Ok(meta) = entry.metadata() else { continue };
            if fsx::is_reparse_point(&meta) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if self.matcher.excluded(&name, &child_rel) {
                continue;
            }
            let path = entry.path();
            if meta.is_dir() {
                if self.filter.recursive && depth < MAX_DEPTH {
                    self.dir(&path, &child_rel, depth + 1);
                    self.maybe_remove_dir(&path);
                }
            } else {
                self.file(&path, &name, &child_rel, &meta);
            }
        }
    }

    fn file(&mut self, path: &Path, name: &str, rel: &str, meta: &Metadata) {
        if !self.matcher.included(name, rel)
            || meta.len() < self.filter.min_size_bytes
            || age(meta, self.now) < self.min_age
        {
            return;
        }
        let size = meta.len();
        self.report.files += 1;
        self.report.bytes += size;
        self.report
            .consider_largest(&path.display().to_string(), size);
        self.remove(path, meta, size);
        if let Some(ticker) = &self.opts.ticker {
            ticker.tick(self.report);
        }
    }

    fn remove(&mut self, path: &Path, meta: &Metadata, size: u64) {
        if self.opts.dry_run {
            return;
        }
        let result = match self.action {
            Action::ReportOnly => return,
            Action::RecycleBin => fsx::send_to_recycle_bin(path),
            Action::Delete => {
                if fsx::is_readonly(meta) {
                    let mut perms = meta.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    perms.set_readonly(false);
                    let _ = std::fs::set_permissions(path, perms);
                }
                std::fs::remove_file(path)
            }
        };
        match result {
            Ok(()) => {
                self.report.deleted_files += 1;
                self.report.deleted_bytes += size;
            }
            Err(e) if vanished(&e) => {}
            Err(e) if is_locked(&e) => {
                self.report.locked_files += 1;
                if self.opts.schedule_locked_on_reboot && self.action == Action::Delete {
                    match fsx::delete_on_reboot(path) {
                        Ok(()) => self.report.scheduled_on_reboot += 1,
                        Err(e) => self.report.error(format!(
                            "{}: pianificazione al riavvio: {e}",
                            path.display()
                        )),
                    }
                }
            }
            Err(e) => self.report.error(format!("{}: {e}", path.display())),
        }
    }

    fn maybe_remove_dir(&mut self, dir: &Path) {
        if !self.filter.remove_empty_dirs || self.opts.dry_run || self.action != Action::Delete {
            return;
        }
        // Creation time only: deleting the content just updated the mtime.
        let old_enough = std::fs::symlink_metadata(dir).is_ok_and(|m| {
            m.created()
                .ok()
                .and_then(|t| self.now.duration_since(t).ok())
                .unwrap_or(Duration::ZERO)
                >= self.min_age
        });
        // remove_dir only succeeds on an empty folder.
        if old_enough && std::fs::remove_dir(dir).is_ok() {
            self.report.removed_dirs += 1;
        }
    }
}

/// Scans (dry run) or cleans one already-guarded root.
pub fn process_root(
    root: &Path,
    filter: &Filter,
    matcher: &Matcher,
    action: Action,
    opts: &RunOptions,
    report: &mut CategoryReport,
) {
    let mut walk = Walk {
        filter,
        matcher,
        action,
        opts,
        min_age: Duration::from_secs(filter.min_age_hours.saturating_mul(3600)),
        now: SystemTime::now(),
        report,
    };
    walk.dir(root, "", 0);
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

    fn run(root: &Path, filter: &Filter, action: Action, dry_run: bool) -> CategoryReport {
        let m = Matcher::new(filter).unwrap();
        let mut r = CategoryReport::new("t", "t");
        let opts = RunOptions {
            dry_run,
            schedule_locked_on_reboot: false,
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
        t.start(1, "a");
        let cat = CategoryReport {
            files: 3,
            bytes: 30,
            ..CategoryReport::default()
        };
        t.tick(&cat); // too soon: not sent
        t.finish(&cat);
        t.start(2, "b");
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
            cancel: vec![
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(true)),
            ],
            ticker: None,
        };
        process_root(
            t.path(),
            &Filter::default(),
            &m,
            Action::Delete,
            &opts,
            &mut r,
        );
        assert_eq!(r.deleted_files, 0);
        assert!(t.path().join("a.tmp").exists());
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
}
