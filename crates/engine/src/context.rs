//! Who and where we clean: user profiles, `%VAR%` expansion and `*` segments.

use onlyclean_i18n::{Msg, t};
use std::path::{Path, PathBuf};

/// A user profile whose per-user categories are cleaned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Security identifier, when known (all-users mode).
    pub sid: Option<String>,
    pub dir: PathBuf,
    pub local_appdata: PathBuf,
    pub roaming_appdata: PathBuf,
}

impl Profile {
    /// A profile laid out the standard way under `dir`.
    pub fn from_dir(dir: PathBuf, sid: Option<String>) -> Profile {
        Profile {
            local_appdata: dir.join("AppData").join("Local"),
            roaming_appdata: dir.join("AppData").join("Roaming"),
            sid,
            dir,
        }
    }

    /// The account running this process, as its environment describes it.
    pub fn current() -> Option<Profile> {
        let dir = PathBuf::from(std::env::var_os("USERPROFILE")?);
        let mut p = Profile::from_dir(dir, None);
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            p.local_appdata = local.into();
        }
        if let Some(roaming) = std::env::var_os("APPDATA") {
            p.roaming_appdata = roaming.into();
        }
        Some(p)
    }

    fn var(&self, name: &str) -> Option<String> {
        let path = match name {
            "USERPROFILE" => &self.dir,
            "LOCALAPPDATA" => &self.local_appdata,
            "APPDATA" => &self.roaming_appdata,
            "TEMP" | "TMP" => return Some(self.local_appdata.join("Temp").display().to_string()),
            "USERSID" => return self.sid.clone(),
            _ => return None,
        };
        Some(path.display().to_string())
    }
}

/// Real user profiles of this machine, from the registry ProfileList.
/// Service accounts (SYSTEM, LocalService, NetworkService) are left out.
pub fn all_profiles() -> Vec<Profile> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    let Ok(list) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList")
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for sid in list.enum_keys().flatten() {
        // Local/domain accounts and Entra ID (Azure AD) accounts.
        if !(sid.starts_with("S-1-5-21-") || sid.starts_with("S-1-12-1-")) || sid.ends_with(".bak")
        {
            continue;
        }
        let Ok(key) = list.open_subkey(&sid) else {
            continue;
        };
        let Ok(raw) = key.get_value::<String, _>("ProfileImagePath") else {
            continue;
        };
        let dir = PathBuf::from(expand_env(&raw));
        if dir.is_dir() {
            out.push(Profile::from_dir(dir, Some(sid)));
        }
    }
    out
}

/// Expands `%VAR%` from the process environment only (registry values).
fn expand_env(text: &str) -> String {
    expand_vars(text, &|name| std::env::var(name).ok()).unwrap_or_else(|_| text.to_string())
}

/// Replaces every `%NAME%` using `lookup`. Unknown variables are an error so
/// that a typo never turns into a different, unintended folder.
pub fn expand_vars(template: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<String, Msg> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after.find('%').ok_or_else(|| {
            Msg::new(|| t!("'%' non chiuso in {template}", "unclosed '%' in {template}"))
        })?;
        let name = after[..end].to_ascii_uppercase();
        if name.is_empty() {
            return Err(Msg::new(|| {
                t!(
                    "variabile vuota in {template}",
                    "empty variable in {template}"
                )
            }));
        }
        let value = lookup(&name).ok_or_else(|| {
            Msg::new(|| {
                t!(
                    "variabile sconosciuta %{name}% in {template}",
                    "unknown variable %{name}% in {template}"
                )
            })
        })?;
        out.push_str(&value);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Expands a path template for a profile (or for the machine when `None`).
pub fn expand_template(template: &str, profile: Option<&Profile>) -> Result<String, Msg> {
    expand_vars(template, &|name| {
        if onlyclean_core::provider::PER_USER_VARS.contains(&name) {
            profile.and_then(|p| p.var(name))
        } else {
            std::env::var(name).ok()
        }
    })
}

/// Resolves `*`/`?` path segments against the existing folders and returns
/// the existing directories that match. Reparse points are never followed.
pub fn resolve_wildcards(path: &str) -> Vec<PathBuf> {
    let normalized = path.replace('/', "\\");
    let mut parts = normalized.split('\\').filter(|s| !s.is_empty());
    let Some(first) = parts.next() else {
        return Vec::new();
    };
    // "C:" must become "C:\" to be the drive root, not the drive's current dir.
    let mut candidates = vec![if first.ends_with(':') {
        PathBuf::from(format!("{first}\\"))
    } else {
        PathBuf::from(first)
    }];
    if normalized.starts_with("\\\\") {
        candidates = vec![PathBuf::from(format!("\\\\{first}"))];
    }
    for part in parts {
        if part.contains(['*', '?']) {
            let Ok(glob) = globset::GlobBuilder::new(part)
                .case_insensitive(true)
                .build()
            else {
                return Vec::new();
            };
            let matcher = glob.compile_matcher();
            let mut next = Vec::new();
            for dir in &candidates {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Ok(meta) = entry.metadata() else { continue };
                    if meta.is_dir()
                        && !crate::fsx::is_reparse_point(&meta)
                        && matcher.is_match(entry.file_name())
                    {
                        next.push(entry.path());
                    }
                }
            }
            next.sort();
            candidates = next;
        } else {
            for c in &mut candidates {
                c.push(part);
            }
        }
    }
    candidates.retain(|p| is_plain_dir(p));
    candidates
}

fn is_plain_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !crate::fsx::is_reparse_point(&m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_known_and_rejects_unknown_vars() {
        let lookup = |n: &str| (n == "HOME").then(|| r"C:\Users\a".to_string());
        assert_eq!(
            expand_vars(r"%home%\Temp", &lookup).unwrap(),
            r"C:\Users\a\Temp"
        );
        assert!(expand_vars(r"%NOPE%\x", &lookup).is_err());
        assert!(expand_vars(r"%HOME\x", &lookup).is_err());
        assert_eq!(expand_vars("plain", &lookup).unwrap(), "plain");
    }

    #[test]
    fn per_user_vars_need_a_profile() {
        assert!(expand_template(r"%LOCALAPPDATA%\Temp", None).is_err());
        let p = Profile::from_dir(PathBuf::from(r"C:\Users\x"), Some("S-1-5-21-1".into()));
        assert_eq!(
            expand_template(r"%TEMP%", Some(&p)).unwrap(),
            r"C:\Users\x\AppData\Local\Temp"
        );
        assert_eq!(
            expand_template(r"%USERSID%", Some(&p)).unwrap(),
            "S-1-5-21-1"
        );
    }

    #[test]
    fn resolves_wildcard_segments() {
        let tmp = tempfile::tempdir().unwrap();
        for d in ["Default", "Profile 1", "System Profile"] {
            std::fs::create_dir_all(tmp.path().join("User Data").join(d).join("Cache")).unwrap();
        }
        std::fs::write(tmp.path().join("User Data").join("Local State"), "x").unwrap();
        let template = format!(r"{}\User Data\*\Cache", tmp.path().display());
        let found = resolve_wildcards(&template);
        assert_eq!(found.len(), 3);
        let template = format!(r"{}\User Data\Prof*\Cache", tmp.path().display());
        assert_eq!(resolve_wildcards(&template).len(), 1);
        assert!(resolve_wildcards(&format!(r"{}\missing\*", tmp.path().display())).is_empty());
    }
}
