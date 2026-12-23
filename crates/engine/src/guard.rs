//! Safety guard: decides whether a folder may be used as a cleaning root.
//!
//! The rules live in code and cannot be relaxed by the configuration:
//! - a root may never be a drive root, nor a protected folder, nor contain one
//!   (so `C:\`, `C:\Windows` or a whole user profile can never be cleaned);
//! - a root may never be inside a system subtree such as `System32`,
//!   `WinSxS`, `Program Files` or a OneDrive folder.
//!
//! Roots are canonicalized first, so junctions and symlinks pointing into a
//! protected place are caught too.

use crate::context::Profile;
use crate::handle::without_verbatim;
use onlyclean_i18n::{Msg, t};
use std::path::{Path, PathBuf};

pub struct Guard {
    /// The root may be neither equal to, nor an ancestor of, these.
    protected: Vec<String>,
    /// The root may not be equal to, inside, or an ancestor of these.
    forbidden_subtrees: Vec<String>,
    /// Folders (as written, lower case) that may legitimately be junctions,
    /// like `C:\Users` moved to another disk: a link in a root's path is
    /// accepted only on one of these or on one of their ancestors.
    relocatable: Vec<String>,
}

/// Lower case, `\` separators, no trailing `\` (except a drive root), not
/// canonicalized: the path as written.
fn literal(path: &Path) -> String {
    let mut s = path.display().to_string().replace('/', "\\").to_lowercase();
    while s.ends_with('\\') && s.len() > 3 {
        s.pop();
    }
    s
}

fn norm(path: &Path) -> String {
    let canonical =
        without_verbatim(dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()));
    let mut s = canonical
        .display()
        .to_string()
        .replace('/', "\\")
        .to_lowercase();
    while s.ends_with('\\') && s.len() > 3 {
        s.pop();
    }
    s
}

/// `a` is `b` or one of its ancestors.
fn is_same_or_ancestor(a: &str, b: &str) -> bool {
    a == b || (b.starts_with(a) && (a.ends_with('\\') || b[a.len()..].starts_with('\\')))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

impl Guard {
    pub fn new(profiles: &[Profile]) -> Guard {
        let windir = env_path("WINDIR")
            .or_else(|| env_path("SystemRoot"))
            .unwrap_or_else(|| r"C:\Windows".into());
        // "C:" alone would mean the current directory of drive C.
        let system_drive = std::env::var("SystemDrive")
            .map(|d| PathBuf::from(format!("{}\\", d.trim_end_matches('\\'))))
            .unwrap_or_else(|_| r"C:\".into());

        let mut protected: Vec<PathBuf> = vec![windir.clone(), system_drive.join("Users")];
        protected.extend(env_path("ProgramData"));
        protected.extend(env_path("PUBLIC"));
        let mut relocatable = protected.clone();

        let mut subtrees: Vec<PathBuf> = [
            "System32",
            "SysWOW64",
            "SysArm32",
            "WinSxS",
            "servicing",
            "Installer",
            "Boot",
            "assembly",
            "Microsoft.NET",
            "Fonts",
            "INF",
            "CSC",
        ]
        .iter()
        .map(|d| windir.join(d))
        .collect();
        for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
            subtrees.extend(env_path(var));
            relocatable.extend(env_path(var));
        }
        subtrees.push(system_drive.join("System Volume Information"));
        subtrees.push(system_drive.join("Recovery"));

        // Every profile of the machine is protected, not only the ones being
        // cleaned: a link must never lead a clean of one user into another
        // user's profile.
        let mut all_profiles: Vec<Profile> = profiles.to_vec();
        all_profiles.extend(Profile::current());
        all_profiles.extend(crate::context::all_profiles());
        for p in &all_profiles {
            relocatable.push(p.dir.clone());
            relocatable.push(p.local_appdata.clone());
            relocatable.push(p.roaming_appdata.clone());
            protected.push(p.dir.clone());
            protected.push(p.local_appdata.clone());
            protected.push(p.roaming_appdata.clone());
            protected.push(p.local_appdata.join("Microsoft"));
            protected.push(p.local_appdata.join("Packages"));
            for d in [
                "Documents",
                "Desktop",
                "Pictures",
                "Videos",
                "Music",
                "Favorites",
                "Contacts",
                "Saved Games",
            ] {
                protected.push(p.dir.join(d));
            }
            // Common synced folders directly under a profile root. Sync
            // roots relocated elsewhere are not discoverable by this check.
            if let Ok(entries) = std::fs::read_dir(&p.dir) {
                for e in entries.flatten() {
                    let name = e.file_name().to_string_lossy().to_lowercase();
                    if ["onedrive", "dropbox", "google drive", "icloud", "box"]
                        .iter()
                        .any(|s| name.starts_with(s))
                    {
                        subtrees.push(e.path());
                    }
                }
            }
        }

        Guard {
            protected: protected.iter().map(|p| norm(p)).collect(),
            forbidden_subtrees: subtrees.iter().map(|p| norm(p)).collect(),
            relocatable: relocatable.iter().map(|p| literal(p)).collect(),
        }
    }

    /// Checks a root found for a category: no link anywhere in its path
    /// (except on relocated system folders), then [`Guard::check_root`]. For a
    /// per-user category (`owner`), the root must also stay inside that
    /// user's profile once links are resolved.
    pub fn check_job(&self, root: &Path, owner: Option<&Profile>) -> Result<PathBuf, Msg> {
        self.check_links(root)?;
        let canonical = self.check_root(root)?;
        if let Some(profile) = owner {
            let home = norm(&profile.dir);
            let n = norm(&canonical);
            if n == home || !is_same_or_ancestor(&home, &n) {
                return Err(Msg::new(|| {
                    t!(
                        "{}: fuori dal profilo {}",
                        "{}: outside the profile {}",
                        canonical.display(),
                        profile.dir.display()
                    )
                }));
            }
        }
        Ok(canonical)
    }

    /// Checks the folder of a single file listed in the code (see
    /// `onlyclean_core::provider::builtin_files`) and returns the file's
    /// path in its canonical form. The folder itself may be a protected one:
    /// only that file is touched, never the rest. No link is accepted on the
    /// way; whether the file is one is checked when it is opened.
    pub fn check_file(&self, file: &Path) -> Result<PathBuf, Msg> {
        let error = |e: std::io::Error| Msg::new(|| format!("{}: {e}", file.display()));
        let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
            return Err(error(std::io::ErrorKind::InvalidInput.into()));
        };
        self.check_links(dir)?;
        let dir = dunce::canonicalize(dir)
            .map(without_verbatim)
            .map_err(error)?;
        Ok(dir.join(name))
    }

    /// Refuses a symlink, junction or mount point in any component of `root`
    /// as written, unless that component is a relocatable system folder or
    /// one of its ancestors.
    fn check_links(&self, root: &Path) -> Result<(), Msg> {
        let mut prefix = PathBuf::new();
        for component in root.components() {
            prefix.push(component);
            if prefix.parent().is_none() {
                continue; // prefix or drive root
            }
            let Ok(meta) = std::fs::symlink_metadata(&prefix) else {
                continue; // missing: check_root reports it
            };
            if crate::fsx::is_reparse_point(&meta) {
                let p = literal(&prefix);
                if !self.relocatable.iter().any(|r| is_same_or_ancestor(&p, r)) {
                    return Err(Msg::new(|| {
                        t!(
                            "{}: il percorso passa per un collegamento ({})",
                            "{}: the path goes through a link ({})",
                            root.display(),
                            prefix.display()
                        )
                    }));
                }
            }
        }
        Ok(())
    }

    /// Returns the canonical root when it may be cleaned, or the reason why not.
    pub fn check_root(&self, root: &Path) -> Result<PathBuf, Msg> {
        let canonical = dunce::canonicalize(root)
            .map(without_verbatim)
            .map_err(|e| Msg::new(|| format!("{}: {e}", root.display())))?;
        let n = norm(&canonical);
        let display = canonical.display();
        if canonical.parent().is_none() || n.len() <= 3 {
            return Err(Msg::new(|| {
                t!(
                    "{display}: la radice di un disco non può essere pulita",
                    "{display}: the root of a drive cannot be cleaned"
                )
            }));
        }
        if !canonical.is_absolute() {
            return Err(Msg::new(|| {
                t!(
                    "{display}: il percorso deve essere assoluto",
                    "{display}: the path must be absolute"
                )
            }));
        }
        for p in &self.protected {
            if is_same_or_ancestor(&n, p) {
                return Err(Msg::new(|| {
                    t!(
                        "{display}: cartella protetta (contiene o è {p})",
                        "{display}: protected folder (holds or is {p})"
                    )
                }));
            }
        }
        for s in &self.forbidden_subtrees {
            if is_same_or_ancestor(&n, s) || is_same_or_ancestor(s, &n) {
                return Err(Msg::new(|| {
                    t!(
                        "{display}: area di sistema o sincronizzata ({s})",
                        "{display}: system or synced area ({s})"
                    )
                }));
            }
        }
        Ok(canonical)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> Guard {
        Guard::new(&[])
    }

    fn windir() -> PathBuf {
        env_path("WINDIR").unwrap()
    }

    #[test]
    fn ancestor_check_respects_component_boundaries() {
        assert!(is_same_or_ancestor(r"c:\a", r"c:\a\b"));
        assert!(is_same_or_ancestor(r"c:\a", r"c:\a"));
        assert!(!is_same_or_ancestor(r"c:\a", r"c:\ab"));
        assert!(is_same_or_ancestor(r"c:\", r"c:\a"));
    }

    /// A long root keeps the `\\?\` form when it is canonicalized: the rules
    /// must see through it.
    #[test]
    fn long_roots_follow_the_same_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let long = base.join("a".repeat(150)).join("b".repeat(150));
        std::fs::create_dir_all(&long).unwrap();
        let mut g = guard();
        let root = g.check_root(&long).unwrap();
        assert!(!root.display().to_string().starts_with(r"\\"), "{root:?}");
        g.forbidden_subtrees.push(norm(&base));
        assert!(g.check_root(&long).is_err());
        g.forbidden_subtrees.pop();
        g.protected.push(norm(&long));
        assert!(g.check_root(&long).is_err());
    }

    #[test]
    fn refuses_dangerous_roots() {
        let g = guard();
        let profile = Profile::current().unwrap();
        for p in [
            PathBuf::from(r"C:\"),
            windir(),
            windir().join("System32"),
            windir().join("System32").join("drivers"),
            windir().join("WinSxS"),
            env_path("ProgramFiles").unwrap(),
            profile.dir.clone(),
            profile.local_appdata.clone(),
            profile.dir.join("Documents"),
            PathBuf::from(r"C:\Users"),
        ] {
            if p.exists() {
                assert!(
                    g.check_root(&p).is_err(),
                    "{} should be refused",
                    p.display()
                );
            }
        }
    }

    #[test]
    fn allows_cache_folders() {
        let g = guard();
        let temp = windir().join("Temp");
        if temp.exists() {
            assert!(g.check_root(&temp).is_ok());
        }
        let tmp = tempfile::tempdir().unwrap();
        assert!(g.check_root(tmp.path()).is_ok());
    }

    fn junction(link: &Path, target: &Path) {
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "mklink /J {}", link.display());
    }

    #[test]
    fn refuses_a_link_in_the_middle_of_a_root() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir_all(real.join("sub").join("Cache")).unwrap();
        junction(&tmp.path().join("link"), &real);
        let g = guard();
        assert!(g.check_job(&real.join("sub").join("Cache"), None).is_ok());
        let err = g
            .check_job(&tmp.path().join("link").join("sub").join("Cache"), None)
            .unwrap_err();
        assert!(
            err.contains("collegamento") || err.contains("link"),
            "{err}"
        );
    }

    /// A single file may be in a folder that stays refused as a root, but
    /// not behind a link.
    #[test]
    fn single_files_do_not_open_their_folder() {
        let g = guard();
        let dump = g.check_file(&windir().join("MEMORY.DMP")).unwrap();
        assert!(dump.ends_with("MEMORY.DMP"));
        assert!(g.check_job(&windir(), None).is_err());

        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = tmp.path().join("link");
        junction(&link, &real);
        assert!(g.check_file(&real.join("a.dmp")).is_ok());
        assert!(g.check_file(&link.join("a.dmp")).is_err());
    }

    #[test]
    fn per_user_roots_stay_in_their_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir_all(a.join("Cache")).unwrap();
        std::fs::create_dir_all(b.join("Cache")).unwrap();
        let owner = Profile::from_dir(a.clone(), None);
        let g = guard();
        assert!(g.check_job(&a.join("Cache"), Some(&owner)).is_ok());
        let err = g.check_job(&b.join("Cache"), Some(&owner)).unwrap_err();
        assert!(
            err.contains("fuori dal profilo") || err.contains("outside the profile"),
            "{err}"
        );
        assert!(g.check_job(&a, Some(&owner)).is_err(), "the profile itself");
    }

    #[test]
    fn refuses_missing_root() {
        assert!(
            guard()
                .check_root(Path::new(r"C:\definitely\not\here\onlyclean"))
                .is_err()
        );
    }
}
