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
use std::path::{Path, PathBuf};

pub struct Guard {
    /// The root may be neither equal to, nor an ancestor of, these.
    protected: Vec<String>,
    /// The root may not be equal to, inside, or an ancestor of these.
    forbidden_subtrees: Vec<String>,
}

fn norm(path: &Path) -> String {
    let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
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
        }
        subtrees.push(system_drive.join("System Volume Information"));
        subtrees.push(system_drive.join("Recovery"));

        let mut all_profiles: Vec<Profile> = profiles.to_vec();
        all_profiles.extend(Profile::current());
        for p in &all_profiles {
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
            // OneDrive, "OneDrive - Company", Dropbox, Google Drive...: synced
            // folders where a delete would propagate to the cloud.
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
        }
    }

    /// Returns the canonical root when it may be cleaned, or the reason why not.
    pub fn check_root(&self, root: &Path) -> Result<PathBuf, String> {
        let canonical =
            dunce::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
        let n = norm(&canonical);
        let display = canonical.display();
        if canonical.parent().is_none() || n.len() <= 3 {
            return Err(format!(
                "{display}: la radice di un disco non può essere pulita"
            ));
        }
        if !canonical.is_absolute() {
            return Err(format!("{display}: il percorso deve essere assoluto"));
        }
        for p in &self.protected {
            if is_same_or_ancestor(&n, p) {
                return Err(format!("{display}: cartella protetta (contiene o è {p})"));
            }
        }
        for s in &self.forbidden_subtrees {
            if is_same_or_ancestor(&n, s) || is_same_or_ancestor(s, &n) {
                return Err(format!("{display}: area di sistema o sincronizzata ({s})"));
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

    #[test]
    fn refuses_missing_root() {
        assert!(
            guard()
                .check_root(Path::new(r"C:\definitely\not\here\onlyclean"))
                .is_err()
        );
    }
}
