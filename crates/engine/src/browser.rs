//! Tells whether the browser that owns a cache folder is running.
//!
//! A browser keeps an index of its cache in memory: files deleted under it
//! leave pages without styles or images until they are reloaded. Every
//! browser holds a lock file open for as long as it uses a profile, so that
//! file tells which user's browser, and which channel, is running. A process
//! name would not: all the Chrome channels are `chrome.exe`.
//!
//! Thunderbird is built on Firefox and works the same way, and so do the
//! Store apps that show their pages with WebView2, which is Edge.

use crate::context::Profile;
use std::io::ErrorKind;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

/// The lock file of the browser that owns a cache folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserLock {
    /// Name for the report, such as "Chrome" or "Edge Beta". Empty for a part
    /// of Windows, which the user cannot close: not worth a note.
    pub name: String,
    file: PathBuf,
}

impl BrowserLock {
    /// The lock for a cache folder of the built-in category `id`, `None` for
    /// the other categories.
    pub fn of(id: &str, root: &Path, profile: &Profile) -> Option<BrowserLock> {
        let rel = root.strip_prefix(&profile.local_appdata).ok()?;
        let parts: Vec<&str> = rel.iter().filter_map(|p| p.to_str()).collect();
        let (name, file) = match (id, parts.as_slice()) {
            ("browser_firefox", ["Mozilla", "Firefox", "Profiles", name, ..]) => (
                "Firefox",
                profile
                    .roaming_appdata
                    .join(r"Mozilla\Firefox\Profiles")
                    .join(name)
                    .join("parent.lock"),
            ),
            ("mail_thunderbird", ["Thunderbird", "Profiles", name, ..]) => (
                "Thunderbird",
                profile
                    .roaming_appdata
                    .join(r"Thunderbird\Profiles")
                    .join(name)
                    .join("parent.lock"),
            ),
            ("browser_chromium", ["Opera Software", name, ..]) => (
                *name,
                profile
                    .roaming_appdata
                    .join("Opera Software")
                    .join(name)
                    .join("lockfile"),
            ),
            ("webview_apps", ["Packages", package, ..]) => {
                let data = parts.iter().position(|p| *p == "EBWebView")?;
                let mut file = profile.local_appdata.clone();
                file.extend(&parts[..=data]);
                (package_name(package), file.join("lockfile"))
            }
            ("browser_chromium", parts) => {
                let data = parts.iter().position(|p| *p == "User Data")?;
                let mut file = profile.local_appdata.clone();
                file.extend(&parts[..=data]);
                (*parts.get(data.checked_sub(1)?)?, file.join("lockfile"))
            }
            _ => return None,
        };
        Some(BrowserLock {
            name: name.to_string(),
            file,
        })
    }

    /// True while the browser runs. A lock file left behind by a crash can be
    /// opened, one in use cannot. Any other failure counts as running, to
    /// stay on the safe side.
    pub fn held(&self) -> bool {
        // Write access, never used: Chromium lets others open it for reading.
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(&self.file);
        match opened {
            Ok(_) => false,
            Err(e) => e.kind() != ErrorKind::NotFound,
        }
    }
}

/// `WhatsAppDesktop` for `5319275A.WhatsAppDesktop_cv1g1gvanyjgm`: a package
/// folder is `<publisher>.<name>_<publisher id>`, the publisher being optional.
fn package_name(folder: &str) -> &str {
    let full = folder.split('_').next().unwrap_or(folder);
    match full.split_once('.') {
        Some(("MicrosoftWindows", _)) => "",
        Some((_, name)) => name,
        None => full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Options, Target, run};
    use onlyclean_core::ProviderDef;
    use std::fs;

    fn profile(dir: &Path) -> Profile {
        Profile::from_dir(dir.to_path_buf(), None)
    }

    fn provider(id: &str) -> ProviderDef {
        onlyclean_core::builtin_providers()
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
    }

    fn write(path: PathBuf) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"12345").unwrap();
        path
    }

    /// Opens the lock file as Chromium does.
    fn hold(path: &Path) -> fs::File {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .unwrap()
    }

    #[test]
    fn finds_the_lock_of_each_browser() {
        let p = profile(Path::new(r"C:\Users\a"));
        let lock = |id: &str, rel: &str| {
            BrowserLock::of(id, &p.local_appdata.join(rel), &p)
                .map(|l| (l.name, l.file.display().to_string()))
        };
        let some = |name: &str, file: &str| Some((name.into(), format!(r"C:\Users\a\{file}")));
        assert_eq!(
            lock("browser_chromium", r"Google\Chrome\User Data\Default\Cache"),
            some("Chrome", r"AppData\Local\Google\Chrome\User Data\lockfile")
        );
        assert_eq!(
            lock(
                "browser_chromium",
                r"Microsoft\Edge Beta\User Data\ShaderCache"
            ),
            some(
                "Edge Beta",
                r"AppData\Local\Microsoft\Edge Beta\User Data\lockfile"
            )
        );
        assert_eq!(
            lock(
                "browser_chromium",
                r"Google\Chrome\User Data\BrowserMetrics"
            ),
            some("Chrome", r"AppData\Local\Google\Chrome\User Data\lockfile")
        );
        assert_eq!(
            lock("browser_chromium", r"Opera Software\Opera Stable\Cache"),
            some(
                "Opera Stable",
                r"AppData\Roaming\Opera Software\Opera Stable\lockfile"
            )
        );
        assert_eq!(
            lock(
                "browser_chromium",
                r"Opera Software\Opera Stable\Default\Cache"
            ),
            some(
                "Opera Stable",
                r"AppData\Roaming\Opera Software\Opera Stable\lockfile"
            )
        );
        assert_eq!(
            lock(
                "browser_firefox",
                r"Mozilla\Firefox\Profiles\x.default\cache2"
            ),
            some(
                "Firefox",
                r"AppData\Roaming\Mozilla\Firefox\Profiles\x.default\parent.lock"
            )
        );
        assert_eq!(
            lock("mail_thunderbird", r"Thunderbird\Profiles\x.default\cache2"),
            some(
                "Thunderbird",
                r"AppData\Roaming\Thunderbird\Profiles\x.default\parent.lock"
            )
        );
        assert_eq!(lock("user_temp", "Temp"), None);
    }

    /// Every folder of the browser categories has a lock to look at.
    #[test]
    fn no_browser_folder_is_left_without_a_lock() {
        let p = profile(Path::new(r"C:\Users\a"));
        for id in [
            "browser_chromium",
            "browser_firefox",
            "mail_thunderbird",
            "webview_apps",
        ] {
            for root in provider(id).roots {
                let root = crate::context::expand_template(&root, Some(&p)).unwrap();
                assert!(
                    BrowserLock::of(id, Path::new(&root), &p).is_some(),
                    "{root}"
                );
            }
        }
    }

    #[test]
    fn a_running_browser_keeps_its_cache_and_the_others_are_cleaned() {
        let t = tempfile::tempdir().unwrap();
        let p = profile(&dunce::canonicalize(t.path()).unwrap());
        let chrome = p.local_appdata.join(r"Google\Chrome\User Data");
        let edge = p.local_appdata.join(r"Microsoft\Edge\User Data");
        let kept = write(chrome.join(r"Default\Cache\Cache_Data\f_000001"));
        let gone = write(edge.join(r"Default\Cache\Cache_Data\f_000001"));
        // Left behind by a crash: nobody holds it.
        write(edge.join("lockfile"));
        let browser = hold(&chrome.join("lockfile"));

        let providers = [provider("browser_chromium")];
        let options = Options::new(false, Target::Profiles(vec![p]));
        let report = run(&providers, &options);
        assert!(kept.exists() && !gone.exists(), "{report:?}");
        assert_eq!(report.deleted_files(), 1);
        assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
        assert!(report.notes[0].contains("Chrome"), "{:?}", report.notes);

        drop(browser);
        let report = run(&providers, &options);
        assert!(!kept.exists());
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }

    /// Opera keeps the cache in a profile folder of %LOCALAPPDATA% and the
    /// lock file in %APPDATA%.
    #[test]
    fn a_running_opera_keeps_the_cache_of_its_profile_folder() {
        let t = tempfile::tempdir().unwrap();
        let p = profile(&dunce::canonicalize(t.path()).unwrap());
        let opera = r"Opera Software\Opera Stable";
        let cache = p.local_appdata.join(opera).join(r"Default\Cache");
        let file = write(cache.join(r"Cache_Data\f_000001"));
        let browser = hold(&p.roaming_appdata.join(opera).join("lockfile"));

        let providers = [provider("browser_chromium")];
        let options = Options::new(false, Target::Profiles(vec![p]));
        let report = run(&providers, &options);
        assert!(file.exists(), "{report:?}");
        assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
        assert!(
            report.notes[0].contains("Opera Stable"),
            "{:?}",
            report.notes
        );

        drop(browser);
        let report = run(&providers, &options);
        assert!(!file.exists(), "{report:?}");
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }

    #[test]
    fn a_running_thunderbird_keeps_its_cache_and_mail_is_never_touched() {
        let t = tempfile::tempdir().unwrap();
        let p = profile(&dunce::canonicalize(t.path()).unwrap());
        let name = r"Thunderbird\Profiles\x.default-release";
        let file = write(p.local_appdata.join(name).join(r"cache2\entries\A1"));
        let mail = write(p.roaming_appdata.join(name).join(r"Mail\Inbox"));
        let program = hold(&p.roaming_appdata.join(name).join("parent.lock"));

        let providers = [provider("mail_thunderbird")];
        let options = Options::new(false, Target::Profiles(vec![p]));
        let report = run(&providers, &options);
        assert!(file.exists(), "{report:?}");
        assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
        assert!(
            report.notes[0].contains("Thunderbird"),
            "{:?}",
            report.notes
        );

        // The lock file stays after Thunderbird closes, but nobody holds it.
        drop(program);
        let report = run(&providers, &options);
        assert!(!file.exists() && mail.exists(), "{report:?}");
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }

    #[test]
    fn package_names() {
        for (folder, name) in [
            ("5319275A.WhatsAppDesktop_cv1g1gvanyjgm", "WhatsAppDesktop"),
            ("MSTeams_8wekyb3d8bbwe", "MSTeams"),
            ("AxCrypt_r5dj3j3bka4dm", "AxCrypt"),
            ("MicrosoftWindows.Client.CBS_cw5n1h2txyewy", ""),
        ] {
            assert_eq!(package_name(folder), name);
        }
    }

    /// An open Store app keeps its caches, a closed one loses only those.
    #[test]
    fn store_apps_lose_caches_only_and_only_when_closed() {
        let t = tempfile::tempdir().unwrap();
        let p = profile(&dunce::canonicalize(t.path()).unwrap());
        let packages = p.local_appdata.join("Packages");
        let open = packages.join(r"5319275A.WhatsAppDesktop_x\LocalCache\EBWebView");
        let shell = packages.join(r"MicrosoftWindows.Client.CBS_x\LocalState\EBWebView");
        let teams = packages.join(r"MSTeams_x\LocalCache\Microsoft\MSTeams\EBWebView");
        let kept = [
            write(open.join(r"Default\Cache\Cache_Data\f_1")),
            write(shell.join(r"Default\Code Cache\js\a")),
            write(teams.join(r"WV2Profile_tfw\IndexedDB\x.leveldb\1.log")),
            write(teams.join(r"WV2Profile_tfw\Service Worker\CacheStorage\a\1")),
            write(teams.join(r"WV2Profile_tfw\Network\Cookies")),
            write(teams.join("Local State")),
            write(packages.join(r"MSTeams_x\LocalState\data.db")),
        ];
        let gone = [
            write(teams.join(r"WV2Profile_tfw\Cache\Cache_Data\f_1")),
            write(teams.join(r"WV2Profile_tfw\Code Cache\js\a")),
            write(teams.join(r"GPUPersistentCache\DawnGraphiteCache\a\1")),
            write(teams.join(r"ShaderCache\data_0")),
        ];
        let running = [hold(&open.join("lockfile")), hold(&shell.join("lockfile"))];

        let providers = [provider("webview_apps")];
        let options = Options::new(false, Target::Profiles(vec![p]));
        let report = run(&providers, &options);
        assert!(kept.iter().all(|f| f.exists()), "{report:?}");
        assert!(gone.iter().all(|f| !f.exists()), "{report:?}");
        // Windows' own component is left alone without a note.
        assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
        assert!(
            report.notes[0].contains(": WhatsAppDesktop."),
            "{:?}",
            report.notes
        );

        drop(running);
        let report = run(&providers, &options);
        assert!(!kept[0].exists() && !kept[1].exists(), "{report:?}");
        assert!(kept[2..].iter().all(|f| f.exists()), "{report:?}");
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }

    #[test]
    fn a_browser_opened_during_the_clean_stops_it() {
        let t = tempfile::tempdir().unwrap();
        let p = profile(&dunce::canonicalize(t.path()).unwrap());
        let data = p.local_appdata.join(r"Google\Chrome\User Data");
        let cache = data.join(r"Default\Cache\Cache_Data");
        let index = write(cache.join("index"));
        let files: Vec<PathBuf> = (0..3)
            .map(|n| write(cache.join(format!("f_{n}"))))
            .collect();
        // The browser starts just before the first deletion; the pause lets
        // the next look at the lock file come.
        let lock = data.join("lockfile");
        let mut browser = None;
        crate::clean::BEFORE_DELETE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_: &Path| {
                if browser.is_none() {
                    browser = Some(hold(&lock));
                    std::thread::sleep(crate::clean::LOCK_CHECK_EVERY * 2);
                }
            }));
        });
        let report = run(
            &[provider("browser_chromium")],
            &Options::new(false, Target::Profiles(vec![p])),
        );
        crate::clean::BEFORE_DELETE.with(|hook| *hook.borrow_mut() = None);
        // The index went first: without it the browser starts a new cache
        // instead of trusting one with missing files.
        assert!(!index.exists());
        assert!(files.iter().all(|f| f.exists()), "{report:?}");
        assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
    }
}
