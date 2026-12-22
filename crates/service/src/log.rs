//! Service log: a rotating text file in the data folder, the Windows event
//! log for warnings, errors and run summaries, and the console when debugging.

use crate::win::{EventKind, EventLog};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_LOG_BYTES: u64 = 1024 * 1024;

/// Lines kept for service.log until it is enabled: enough for a start, and
/// bounded, because users may have filled the data folder with links.
const MAX_PENDING: usize = 100;

struct Logger {
    file: PathBuf,
    /// Lines waiting for [`enable_file`]; `None` once the file is in use.
    pending: Mutex<Option<Vec<String>>>,
    events: Option<EventLog>,
    console: bool,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Where a full log is moved: `service.log.1`.
pub fn rotated(file: &Path) -> PathBuf {
    file.with_extension("log.1")
}

/// Starts the log without its file: see [`enable_file`].
pub fn init(file: PathBuf, console: bool) {
    let events = if console {
        None
    } else {
        EventLog::open(onlyclean_ipc::SERVICE_NAME)
    };
    let _ = LOGGER.set(Logger::new(file, events, console));
}

/// Called once the data folder is verified: writes to service.log the lines
/// kept so far and every later one. Until then nothing touches the file, as
/// a link in its path would make SYSTEM write somewhere else.
pub fn enable_file() {
    if let Some(logger) = LOGGER.get() {
        logger.enable_file();
    }
}

impl Logger {
    fn new(file: PathBuf, events: Option<EventLog>, console: bool) -> Logger {
        Logger {
            file,
            pending: Mutex::new(Some(Vec::new())),
            events,
            console,
        }
    }

    fn enable_file(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        for line in pending.take().unwrap_or_default() {
            self.append(&line);
        }
    }

    fn write(&self, kind: EventKind, label: &str, message: &str, to_event_log: bool) {
        let line = format!("{} [{label}] {message}\r\n", timestamp());
        if self.console {
            print!("{line}");
        }
        if to_event_log && let Some(events) = &self.events {
            events.write(kind, message);
        }
        // Held while writing, so lines and rotation do not mix.
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        match pending.as_mut() {
            Some(lines) if lines.len() < MAX_PENDING => lines.push(line),
            Some(_) => {}
            None => self.append(&line),
        }
    }

    /// Only with `pending` locked and the file enabled.
    fn append(&self, line: &str) {
        if std::fs::metadata(&self.file).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
            let _ = std::fs::rename(&self.file, rotated(&self.file));
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

fn write(kind: EventKind, label: &str, message: &str, to_event_log: bool) {
    match LOGGER.get() {
        Some(logger) => logger.write(kind, label, message, to_event_log),
        None => eprintln!("[{label}] {message}"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_untouched_until_enabled() {
        let dir = std::env::temp_dir().join(format!("onlyclean-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("service.log");
        let old = dir.join("service.log.1");
        // Big enough to be rotated by the first write.
        std::fs::write(&file, vec![b'x'; MAX_LOG_BYTES as usize + 1]).unwrap();
        let logger = Logger::new(file.clone(), None, false);
        for i in 0..MAX_PENDING + 5 {
            logger.write(EventKind::Error, "ERROR", &format!("early {i}."), true);
        }
        assert_eq!(std::fs::metadata(&file).unwrap().len(), MAX_LOG_BYTES + 1);
        assert!(!old.exists());

        logger.enable_file();
        logger.write(EventKind::Info, "INFO", "late", false);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(old.exists());
        assert_eq!(text.lines().count(), MAX_PENDING + 1);
        assert!(text.lines().next().unwrap().ends_with("[ERROR] early 0."));
        assert!(text.ends_with("[INFO] late\r\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
