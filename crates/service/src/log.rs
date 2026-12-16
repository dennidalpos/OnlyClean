//! Service log: a rotating text file in the data folder, the Windows event
//! log for warnings, errors and run summaries, and the console when debugging.

use crate::win::{EventKind, EventLog};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const MAX_LOG_BYTES: u64 = 1024 * 1024;

struct Logger {
    file: PathBuf,
    lock: Mutex<()>,
    events: Option<EventLog>,
    console: bool,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

pub fn init(file: PathBuf, console: bool) {
    let _ = LOGGER.set(Logger {
        file,
        lock: Mutex::new(()),
        events: if console {
            None
        } else {
            EventLog::open(onlyclean_ipc::SERVICE_NAME)
        },
        console,
    });
}

fn write(kind: EventKind, label: &str, message: &str, to_event_log: bool) {
    let Some(logger) = LOGGER.get() else {
        eprintln!("[{label}] {message}");
        return;
    };
    let line = format!("{} [{label}] {message}\r\n", timestamp());
    if logger.console {
        print!("{line}");
    }
    if to_event_log && let Some(events) = &logger.events {
        events.write(kind, message);
    }
    let _guard = logger.lock.lock().unwrap_or_else(|e| e.into_inner());
    if std::fs::metadata(&logger.file).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        let _ = std::fs::rename(&logger.file, logger.file.with_extension("log.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&logger.file)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

pub fn info(message: &str) {
    write(EventKind::Info, "INFO", message, false);
}

/// Info that also goes to the event log (run summaries, start/stop).
pub fn event(message: &str) {
    write(EventKind::Info, "INFO", message, true);
}

pub fn warn(message: &str) {
    write(EventKind::Warning, "WARN", message, true);
}

/// Warning for service.log only: details such as file paths, which may name
/// other users and would flood the event log.
pub fn warn_file(message: &str) {
    write(EventKind::Warning, "WARN", message, false);
}

pub fn error(message: &str) {
    write(EventKind::Error, "ERROR", message, true);
}

/// UTC time as `YYYY-MM-DD HH:MM:SS`, without a date crate.
pub fn timestamp() -> String {
    onlyclean_core::report::format_utc(onlyclean_ipc::now_unix())
}
