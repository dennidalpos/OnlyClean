use onlyclean_i18n::{Msg, plural, t};
use serde::{Deserialize, Serialize};

/// Result of one category, for a scan (preview) or a clean.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryReport {
    pub id: String,
    pub name: String,
    /// Expanded folders that exist and were analysed.
    pub roots: Vec<String>,
    /// Files that match the rules.
    pub files: u64,
    pub bytes: u64,
    /// Files actually removed (0 for a scan or report-only rule).
    pub deleted_files: u64,
    pub deleted_bytes: u64,
    pub removed_dirs: u64,
    /// Files in use, skipped or scheduled for deletion at restart.
    pub locked_files: u64,
    pub scheduled_on_reboot: u64,
    /// Folders refused by the safety guard, with the reason.
    pub refused: Vec<Msg>,
    /// Other errors (access denied, ...), capped to keep reports small.
    pub errors: Vec<Msg>,
    pub error_count: u64,
    /// Largest matching files, for the preview.
    pub largest: Vec<(String, u64)>,
}

pub const MAX_ERRORS: usize = 20;
pub const MAX_LARGEST: usize = 10;

impl CategoryReport {
    pub fn new(id: &str, name: &str) -> Self {
        CategoryReport {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        }
    }

    pub fn error(&mut self, message: impl Into<Msg>) {
        self.error_count += 1;
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(message.into());
        }
    }

    pub fn consider_largest(&mut self, path: &str, size: u64) {
        if self.largest.len() == MAX_LARGEST && self.largest.last().is_some_and(|(_, s)| *s >= size)
        {
            return;
        }
        let at = self.largest.partition_point(|(_, s)| *s >= size);
        self.largest.insert(at, (path.to_string(), size));
        self.largest.truncate(MAX_LARGEST);
    }

    pub fn merge(&mut self, other: CategoryReport) {
        self.roots.extend(other.roots);
        self.files += other.files;
        self.bytes += other.bytes;
        self.deleted_files += other.deleted_files;
        self.deleted_bytes += other.deleted_bytes;
        self.removed_dirs += other.removed_dirs;
        self.locked_files += other.locked_files;
        self.scheduled_on_reboot += other.scheduled_on_reboot;
        self.refused.extend(other.refused);
        self.error_count += other.error_count;
        for e in other.errors {
            if self.errors.len() < MAX_ERRORS {
                self.errors.push(e);
            }
        }
        for (p, s) in other.largest {
            self.consider_largest(&p, s);
        }
    }
}

/// A whole run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub dry_run: bool,
    pub categories: Vec<CategoryReport>,
    /// Notes such as "system categories skipped: not elevated".
    pub notes: Vec<Msg>,
    /// Stopped before the end (Cancel, service shutdown, client gone).
    /// Missing in reports from older services.
    #[serde(default)]
    pub cancelled: bool,
}

/// Where a running scan or clean is, sent while it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// Name of the category being processed, in the service's language.
    pub category: String,
    /// Its id, so a client can show the name in its own language. Missing
    /// from older services.
    #[serde(default)]
    pub category_id: String,
    /// 1-based position of that category, out of `count`.
    pub index: usize,
    pub count: usize,
    /// Totals of the run so far, all categories.
    pub files: u64,
    pub bytes: u64,
    pub deleted_files: u64,
    pub deleted_bytes: u64,
}

impl Progress {
    /// Completed fraction, counting categories: 0.0 to 1.0.
    pub fn fraction(&self) -> f32 {
        if self.count == 0 {
            return 0.0;
        }
        (self.index.saturating_sub(1) as f32 / self.count as f32).clamp(0.0, 1.0)
    }

    /// One line for a status bar, in the current language: "Firefox
    /// cache (3/9): 1234 files, 5.6 MB".
    pub fn line(&self, dry_run: bool) -> String {
        let files = self.files;
        let bytes = format_bytes(self.bytes);
        let amount = if dry_run || self.deleted_files == 0 && self.deleted_bytes == 0 {
            let noun = plural(files, "file", "files");
            t!("{files} file, {bytes}", "{files} {noun}, {bytes}")
        } else {
            let freed = format_bytes(self.deleted_bytes);
            let deleted = self.deleted_files;
            let noun = plural(deleted, "file", "files");
            t!(
                "liberati {freed} ({deleted} file)",
                "freed {freed} ({deleted} {noun})"
            )
        };
        format!(
            "{} ({}/{}): {amount}",
            crate::provider::category_name(&self.category_id, &self.category),
            self.index,
            self.count
        )
    }
}

impl Report {
    pub fn total_bytes(&self) -> u64 {
        self.categories.iter().map(|c| c.bytes).sum()
    }
    pub fn total_files(&self) -> u64 {
        self.categories.iter().map(|c| c.files).sum()
    }
    pub fn deleted_bytes(&self) -> u64 {
        self.categories.iter().map(|c| c.deleted_bytes).sum()
    }
    pub fn deleted_files(&self) -> u64 {
        self.categories.iter().map(|c| c.deleted_files).sum()
    }
}

/// Human-readable size: 1.5 GB, 320 KB, ...
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// UTC `YYYY-MM-DD HH:MM:SSZ` from Unix seconds, without a date crate
/// (civil-from-days, Howard Hinnant).
pub fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_unix_time() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_utc(1_781_136_000), "2026-06-11 00:00:00Z");
        assert_eq!(format_utc(951_782_400 + 3661), "2000-02-29 01:01:01Z");
    }

    #[test]
    fn keeps_only_the_largest_sorted() {
        let mut r = CategoryReport::new("x", "x");
        for i in 0..50u64 {
            r.consider_largest(&format!("f{i}"), (i * 7) % 50);
        }
        assert_eq!(r.largest.len(), MAX_LARGEST);
        assert!(r.largest.windows(2).all(|w| w[0].1 >= w[1].1));
        assert_eq!(r.largest[0].1, 49);
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }
}
