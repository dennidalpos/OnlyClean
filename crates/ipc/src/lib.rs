//! Protocol between the OnlyClean service and its clients (tray, CLI).
//!
//! Transport: the local named pipe [`PIPE_NAME`], byte mode, one request and
//! one response per connection. Each message is a little-endian `u32` length
//! followed by that many bytes of JSON. The service identifies the caller
//! from the pipe itself, never from the message.

use onlyclean_core::{Config, Level, Progress, RegBackup, RegCategory, RegCleanResult, Report};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

pub const PIPE_NAME: &str = r"\\.\pipe\OnlyClean";
/// 2: progress frames during scans and cleans (`RunRequest::progress`),
/// `Request::Cancel`, `Report::cancelled`. Version 1 clients are still served.
pub const PROTOCOL_VERSION: u32 = 2;
pub const SERVICE_NAME: &str = "OnlyClean";
const MAX_MESSAGE: u32 = 16 * 1024 * 1024;
/// Largest request the service accepts. Requests are small (settings, a
/// list of registry entries); only answers carry reports.
pub const MAX_REQUEST: u32 = 1024 * 1024;

/// What started a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Boot,
    Logon,
    Schedule,
    LowDisk,
    Manual,
}

impl Trigger {
    /// Name shown to the user, in the current language.
    pub fn label(self) -> &'static str {
        use onlyclean_i18n::pick;
        match self {
            Trigger::Boot => pick("avvio", "startup"),
            Trigger::Logon => pick("accesso utente", "user sign-in"),
            Trigger::Schedule => pick("pianificata", "scheduled"),
            Trigger::LowDisk => pick("poco spazio", "low disk space"),
            Trigger::Manual => pick("manuale", "manual"),
        }
    }
}

/// [`RunSummary::scope`] of a run for every user and the system categories.
/// Stored as is in the history (older lines have it too), shown translated.
pub const ALL_USERS_SCOPE: &str = "tutti gli utenti";

/// One line of the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    /// Unix time, seconds.
    pub started: u64,
    pub duration_ms: u64,
    pub trigger: Trigger,
    pub dry_run: bool,
    /// Who it ran for: [`ALL_USERS_SCOPE`], a user name, ...
    pub scope: String,
    pub files: u64,
    pub bytes: u64,
    pub deleted_files: u64,
    pub deleted_bytes: u64,
    pub locked_files: u64,
    pub errors: u64,
    /// Stopped before the end. Missing in older history lines.
    #[serde(default)]
    pub cancelled: bool,
    /// SID of the user the run was for, when it was for one user. Kept in the
    /// service's history to tell a standard user their own runs; the service
    /// never sends it to clients. Missing in older history lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<String>,
}

impl RunSummary {
    /// Was it a run for every user? A run with a SID was for that user only,
    /// even if their account is called like [`ALL_USERS_SCOPE`].
    fn is_all_users(&self) -> bool {
        self.sid.is_none() && self.scope == ALL_USERS_SCOPE
    }

    /// May `caller` (SID, user name) see this run without being an
    /// administrator? Runs for every user, and their own: by SID, or by name
    /// in history lines older than the SID.
    pub fn is_for(&self, sid: &str, name: &str) -> bool {
        self.is_all_users()
            || match &self.sid {
                Some(s) => s == sid,
                None => self.scope == name,
            }
    }

    /// [`Self::scope`] for display, in the current language. Clients do not
    /// get the SID, so they cannot tell a user called like
    /// [`ALL_USERS_SCOPE`] from a run for every user.
    pub fn scope_label(&self) -> &str {
        if self.is_all_users() {
            onlyclean_i18n::pick(ALL_USERS_SCOPE, "all users")
        } else {
            &self.scope
        }
    }

    pub fn from_report(
        report: &Report,
        started: u64,
        duration_ms: u64,
        trigger: Trigger,
        scope: String,
    ) -> Self {
        RunSummary {
            started,
            duration_ms,
            trigger,
            dry_run: report.dry_run,
            scope,
            files: report.total_files(),
            bytes: report.total_bytes(),
            deleted_files: report.deleted_files(),
            deleted_bytes: report.deleted_bytes(),
            locked_files: report.categories.iter().map(|c| c.locked_files).sum(),
            errors: report.categories.iter().map(|c| c.error_count).sum(),
            cancelled: report.cancelled,
            sid: None,
        }
    }
}

/// Parameters of a scan or clean asked by a client.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRequest {
    /// Override the configured level.
    pub level: Option<Level>,
    /// Only these category ids (empty = the configured ones).
    pub only: Vec<String>,
    /// Every user profile and the system categories (administrators only);
    /// otherwise the caller's own profile.
    pub all_users: bool,
    /// Send `Response::Progress` frames before the final answer (protocol 2).
    /// Version 1 clients leave it out and get the answer only.
    #[serde(default)]
    pub progress: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Status,
    GetConfig,
    /// Administrators only.
    SetConfig {
        config: Config,
    },
    Scan(RunRequest),
    Clean(RunRequest),
    History {
        limit: usize,
    },
    /// Suspend automatic runs. Administrators only.
    Pause {
        hours: u32,
    },
    /// Administrators only.
    Resume,
    /// Stop the runs the caller started; administrators also stop the
    /// clean in progress, automatic ones included (protocol 2).
    Cancel,
    /// Remove these HKLM registry entries (ids from a scan): the service
    /// scans again, backs up, then removes what is still proposed.
    /// Administrators only (protocol 2). `categories`: also everything the
    /// new scan proposes in these categories, so selecting all of a large
    /// category fits on the UAC command line (0.2.1, empty by default).
    RegistryClean {
        ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        categories: Vec<RegCategory>,
    },
    /// HKLM registry backups kept by the service. Everyone may list them
    /// (administrators only up to 0.2.7).
    RegistryBackups,
    /// Restore one of those backups, by file name. Administrators only.
    RegistryRestore {
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub protocol: u32,
    /// A clean is running.
    pub busy: bool,
    /// Automatic runs suspended until this Unix time.
    pub paused_until: Option<u64>,
    pub last_run: Option<RunSummary>,
    pub config_path: String,
    /// The caller may change the configuration and clean the whole machine.
    pub caller_is_admin: bool,
    pub caller: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Status(Status),
    Config {
        config: Config,
    },
    Report(Report),
    /// Sent before the final answer when `RunRequest::progress` is set.
    Progress(Progress),
    History {
        runs: Vec<RunSummary>,
    },
    RegistryCleaned(RegCleanResult),
    RegistryBackups {
        backups: Vec<RegBackup>,
    },
    /// A backup was restored: values written.
    RegistryRestored {
        values: usize,
    },
    Ok,
    /// Another clean is running.
    Busy,
    Denied {
        message: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug)]
pub enum IpcError {
    NotRunning,
    Timeout,
    Io(std::io::Error),
    Json(serde_json::Error),
    TooLarge(u32),
    Untrusted(String),
}

/// In the current language (see `onlyclean-i18n`).
impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use onlyclean_i18n::{pick, t};
        f.write_str(&match self {
            IpcError::NotRunning => pick(
                "il servizio OnlyClean non è in esecuzione",
                "the OnlyClean service is not running",
            )
            .to_string(),
            IpcError::Timeout => pick(
                "il servizio OnlyClean non risponde",
                "the OnlyClean service does not answer",
            )
            .to_string(),
            IpcError::Io(_) => pick(
                "comunicazione con il servizio",
                "communication with the service",
            )
            .to_string(),
            IpcError::Json(_) => pick("messaggio non valido", "invalid message").to_string(),
            IpcError::TooLarge(n) => t!(
                "messaggio troppo grande ({n} byte)",
                "message too large ({n} bytes)"
            ),
            IpcError::Untrusted(owner) => t!(
                "la pipe OnlyClean non è del servizio (proprietario {owner}): richiesta non \
                 inviata; riavvia il servizio OnlyClean",
                "the OnlyClean pipe does not belong to the service (owner {owner}): request \
                 not sent; restart the OnlyClean service"
            ),
        })
    }
}

impl std::error::Error for IpcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            IpcError::Io(e) => Some(e),
            IpcError::Json(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for IpcError {
    fn from(e: std::io::Error) -> Self {
        IpcError::Io(e)
    }
}

impl From<serde_json::Error> for IpcError {
    fn from(e: serde_json::Error) -> Self {
        IpcError::Json(e)
    }
}

pub fn write_message<W: Write, T: Serialize>(w: &mut W, value: &T) -> Result<(), IpcError> {
    let body = serde_json::to_vec(value)?;
    let len = u32::try_from(body.len()).map_err(|_| IpcError::TooLarge(u32::MAX))?;
    if len > MAX_MESSAGE {
        return Err(IpcError::TooLarge(len));
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&body);
    w.write_all(&frame)?;
    w.flush()?;
    Ok(())
}

pub fn read_message<R: Read, T: DeserializeOwned>(r: &mut R) -> Result<T, IpcError> {
    read_message_up_to(r, MAX_MESSAGE)
}

/// Like [`read_message`] with a lower size limit. Memory grows with the
/// bytes actually received, never with the length the sender declares.
pub fn read_message_up_to<R: Read, T: DeserializeOwned>(
    r: &mut R,
    max: u32,
) -> Result<T, IpcError> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if len > max.min(MAX_MESSAGE) {
        return Err(IpcError::TooLarge(len));
    }
    let mut body = Vec::with_capacity((len as usize).min(64 * 1024));
    r.take(u64::from(len)).read_to_end(&mut body)?;
    if body.len() != len as usize {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    Ok(serde_json::from_slice(&body)?)
}

/// Environment variable that, in debug builds only, lets the client talk to a
/// pipe that is not owned by LocalSystem (`onlyclean-service console`).
pub const DEV_PIPE_ENV: &str = "ONLYCLEAN_DEV_PIPE";

/// SID string of the owner of a kernel object handle.
fn handle_owner(handle: windows_sys::Win32::Foundation::HANDLE) -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::OWNER_SECURITY_INFORMATION;
    let mut owner: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: valid handle and out-pointers; `sd` is freed with LocalFree and
    // `owner` points into it, so it is only used before that.
    unsafe {
        let rc = GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
        let mut s: *mut u16 = std::ptr::null_mut();
        let ok = ConvertSidToStringSidW(owner, &mut s) != 0;
        let err = std::io::Error::last_os_error();
        LocalFree(sd);
        if !ok {
            return Err(err);
        }
        let len = (0..).take_while(|&i| *s.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
        LocalFree(s.cast());
        Ok(sid)
    }
}

/// Fails unless the pipe instance we connected to is owned by LocalSystem.
///
/// The service creates the pipe with an explicit `O:SY` owner. A standard
/// user who creates `\\.\pipe\OnlyClean` while the service is stopped can
/// only own it as themselves (setting another owner needs a privilege), so
/// their fake server is refused before any request leaves the client.
pub fn verify_server(pipe: &std::fs::File) -> Result<(), IpcError> {
    use std::os::windows::io::AsRawHandle;
    let owner = handle_owner(pipe.as_raw_handle())?;
    if owner == "S-1-5-18" {
        Ok(())
    } else {
        Err(IpcError::Untrusted(owner))
    }
}

/// Environment variable that, in debug builds only, replaces the pipe name
/// (just the last part, e.g. `OnlyCleanDev`) for the console service, the CLI
/// and the tray, so they can be tried next to the installed service. Release
/// builds ignore it.
pub const PIPE_NAME_ENV: &str = "ONLYCLEAN_PIPE_NAME";

/// The pipe name chosen with [`PIPE_NAME_ENV`] (debug builds only), when it
/// is set to a valid name: letters, digits, `.`, `-` and `_`, at most 64.
pub fn dev_pipe_suffix() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let name = std::env::var(PIPE_NAME_ENV).ok()?;
    valid_pipe_suffix(&name).then_some(name)
}

fn valid_pipe_suffix(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// The pipe to create or open: [`PIPE_NAME`], or the debug override.
pub fn pipe_name() -> String {
    match dev_pipe_suffix() {
        Some(name) => format!(r"\\.\pipe\{name}"),
        None => PIPE_NAME.to_string(),
    }
}

/// Debug builds accept a non-LocalSystem pipe when [`DEV_PIPE_ENV`] is `1`
/// or a pipe name of their own is set (a console service never owns its pipe
/// as SYSTEM).
fn dev_pipe_allowed() -> bool {
    cfg!(debug_assertions)
        && (std::env::var(DEV_PIPE_ENV).is_ok_and(|v| v == "1") || dev_pipe_suffix().is_some())
}

/// Sends one request to the service and waits for the answer.
pub fn call(request: &Request) -> Result<Response, IpcError> {
    call_pipe(&pipe_name(), request, !dev_pipe_allowed())
}

/// Like [`call`], passing each `Response::Progress` frame to `on_progress`
/// and returning the final answer. Set `RunRequest::progress` to get frames;
/// a version 1 service sends none and just answers.
pub fn call_with_progress(
    request: &Request,
    on_progress: impl FnMut(&Progress),
) -> Result<Response, IpcError> {
    let mut pipe = open_pipe(&pipe_name(), !dev_pipe_allowed())?;
    write_message(&mut pipe, request)?;
    read_until_answer(&mut pipe, on_progress)
}

/// Reads frames until one that is not progress.
fn read_until_answer<R: Read>(
    r: &mut R,
    mut on_progress: impl FnMut(&Progress),
) -> Result<Response, IpcError> {
    loop {
        match read_message(r)? {
            Response::Progress(p) => on_progress(&p),
            answer => return Ok(answer),
        }
    }
}

fn call_pipe(name: &str, request: &Request, verify: bool) -> Result<Response, IpcError> {
    let mut pipe = open_pipe(name, verify)?;
    write_message(&mut pipe, request)?;
    read_message(&mut pipe)
}

fn open_pipe(name: &str, verify: bool) -> Result<std::fs::File, IpcError> {
    use std::os::windows::fs::OpenOptionsExt;
    // SECURITY_SQOS_PRESENT | SecurityIdentification: the service may learn
    // who we are, but can never act as us.
    const SECURITY_IDENTIFICATION: u32 = 1 << 16;
    const ERROR_PIPE_BUSY: i32 = 231;
    // FILE_GENERIC_READ | FILE_WRITE_DATA: exactly what the pipe ACL grants
    // to users. GENERIC_WRITE would also ask for FILE_CREATE_PIPE_INSTANCE.
    const PIPE_CLIENT_ACCESS: u32 = 0x0012_008B;

    let deadline = Instant::now() + Duration::from_secs(10);
    let pipe = loop {
        match std::fs::OpenOptions::new()
            .access_mode(PIPE_CLIENT_ACCESS)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name)
        {
            Ok(p) => break p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(IpcError::NotRunning),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => return Err(IpcError::Timeout),
            Err(e) => return Err(e.into()),
        }
    };
    if verify {
        verify_server(&pipe)?;
    }
    Ok(pipe)
}

/// Current Unix time in seconds.
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_called_like_the_all_users_scope_keeps_their_runs() {
        let run = |scope: &str, sid: Option<&str>| RunSummary {
            sid: sid.map(Into::into),
            ..RunSummary::from_report(&Report::default(), 1, 0, Trigger::Manual, scope.into())
        };
        let theirs = run(ALL_USERS_SCOPE, Some("S-1-5-21-1"));
        assert!(theirs.is_for("S-1-5-21-1", ALL_USERS_SCOPE));
        assert!(!theirs.is_for("S-1-5-21-2", "anna"));
        // Not translated: it is the name of an account.
        onlyclean_i18n::with_lang(onlyclean_i18n::Lang::En, || {
            assert_eq!(theirs.scope_label(), ALL_USERS_SCOPE);
            assert_eq!(run(ALL_USERS_SCOPE, None).scope_label(), "all users");
        });
        // Runs for every user, and lines older than the SID.
        assert!(run(ALL_USERS_SCOPE, None).is_for("S-1-5-21-2", "anna"));
        assert!(run("anna", None).is_for("S-1-5-21-2", "anna"));
        assert!(!run("anna", None).is_for("S-1-5-21-1", "bruno"));
    }

    #[test]
    fn registry_clean_categories_are_optional() {
        let old: Request =
            serde_json::from_str(r#"{"type":"registry_clean","ids":["HKLM\\X"]}"#).unwrap();
        assert_eq!(
            old,
            Request::RegistryClean {
                ids: vec![r"HKLM\X".into()],
                categories: Vec::new(),
            }
        );
        let new = Request::RegistryClean {
            ids: Vec::new(),
            categories: vec![RegCategory::SharedDlls],
        };
        let json = serde_json::to_string(&new).unwrap();
        assert!(json.contains("shared_dlls"), "{json}");
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), new);
    }

    #[test]
    fn pipe_suffix_is_a_plain_name() {
        assert!(valid_pipe_suffix("OnlyCleanDev"));
        assert!(valid_pipe_suffix("only-clean_2.test"));
        for bad in ["", r"..\OnlyClean", "a/b", "con sp", &"x".repeat(65)] {
            assert!(!valid_pipe_suffix(bad), "{bad:?}");
        }
    }

    #[test]
    fn frames_round_trip() {
        let req = Request::Clean(RunRequest {
            level: Some(Level::Deep),
            only: vec!["user_temp".into()],
            all_users: true,
            progress: true,
        });
        let mut buf = Vec::new();
        write_message(&mut buf, &req).unwrap();
        assert_eq!(
            u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize,
            buf.len() - 4
        );
        let back: Request = read_message(&mut buf.as_slice()).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn config_travels_in_requests() {
        let req = Request::SetConfig {
            config: Config::default(),
        };
        let mut buf = Vec::new();
        write_message(&mut buf, &req).unwrap();
        let back: Request = read_message(&mut buf.as_slice()).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn rejects_oversized_frames() {
        let mut buf = (MAX_MESSAGE + 1).to_le_bytes().to_vec();
        buf.extend_from_slice(b"{}");
        assert!(matches!(
            read_message::<_, Request>(&mut buf.as_slice()),
            Err(IpcError::TooLarge(_))
        ));
    }

    /// A fake server owned by the current (non-SYSTEM) user, as an attacker
    /// would create it while the service is stopped. Serves one client and
    /// returns the request it received, if any.
    fn fake_server(name: &str) -> std::thread::JoinHandle<Option<Request>> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW};
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: valid name; default security (owner = current user).
        let h =
            unsafe { CreateNamedPipeW(wide.as_ptr(), 0x3, 0, 1, 4096, 4096, 0, std::ptr::null()) };
        assert_ne!(
            h,
            INVALID_HANDLE_VALUE,
            "{}",
            std::io::Error::last_os_error()
        );
        let h = h as usize;
        std::thread::spawn(move || {
            let h = h as windows_sys::Win32::Foundation::HANDLE;
            // SAFETY: we own the pipe handle; `File` closes it.
            unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) };
            let mut file = unsafe { std::fs::File::from_raw_handle(h) };
            let request = read_message::<_, Request>(&mut file).ok();
            if request.is_some() {
                let _ = write_message(&mut file, &Response::Ok);
            }
            request
        })
    }

    fn test_pipe(tag: &str) -> String {
        format!(r"\\.\pipe\OnlyClean-test-{tag}-{}", std::process::id())
    }

    #[test]
    fn refuses_a_pipe_not_owned_by_local_system() {
        let name = test_pipe("spoof");
        let server = fake_server(&name);
        let result = call_pipe(&name, &Request::Resume, true);
        assert!(
            matches!(&result, Err(IpcError::Untrusted(owner)) if owner != "S-1-5-18"),
            "{result:?}"
        );
        // The fake server never saw the request.
        assert_eq!(server.join().unwrap(), None);
    }

    #[test]
    fn unverified_call_reaches_the_fake_server() {
        // Control test: the fake server works, so the refusal above comes
        // from the owner check and not from a broken pipe.
        let name = test_pipe("dev");
        let server = fake_server(&name);
        let result = call_pipe(&name, &Request::Resume, false).unwrap();
        assert_eq!(result, Response::Ok);
        assert_eq!(server.join().unwrap(), Some(Request::Resume));
    }

    #[test]
    fn progress_frames_come_before_the_answer() {
        let mut buf = Vec::new();
        for i in 1..=3 {
            let p = Progress {
                category: format!("c{i}"),
                index: i,
                count: 3,
                files: i as u64 * 10,
                ..Progress::default()
            };
            write_message(&mut buf, &Response::Progress(p)).unwrap();
        }
        let report = Report {
            cancelled: true,
            ..Report::default()
        };
        write_message(&mut buf, &Response::Report(report.clone())).unwrap();
        let mut seen = Vec::new();
        let answer = read_until_answer(&mut buf.as_slice(), |p| seen.push(p.index)).unwrap();
        assert_eq!(seen, vec![1, 2, 3]);
        assert_eq!(answer, Response::Report(report));
    }

    #[test]
    fn version_1_messages_still_parse() {
        // A 0.1.x client: no `progress` field in its run request.
        let old = br#"{"type":"clean","level":null,"only":[],"all_users":false}"#;
        let req: Request = serde_json::from_slice(old).unwrap();
        assert_eq!(req, Request::Clean(RunRequest::default()));
        // A 0.1.x service: reports and history lines without `cancelled`.
        let old_report = br#"{"type":"report","dry_run":true,"categories":[],"notes":[]}"#;
        let resp: Response = serde_json::from_slice(old_report).unwrap();
        assert_eq!(
            resp,
            Response::Report(Report {
                dry_run: true,
                ..Report::default()
            })
        );
        let old_run = br#"{"started":1,"duration_ms":2,"trigger":"boot","dry_run":false,
            "scope":"x","files":0,"bytes":0,"deleted_files":0,"deleted_bytes":0,
            "locked_files":0,"errors":0}"#;
        let run: RunSummary = serde_json::from_slice(old_run).unwrap();
        assert!(!run.cancelled);
    }

    #[test]
    fn version_1_answer_without_progress_frames() {
        // A new client asking for progress from a 0.1.x service gets the
        // answer alone, and that is fine.
        let mut buf = Vec::new();
        write_message(&mut buf, &Response::Busy).unwrap();
        let mut frames = 0;
        let answer = read_until_answer(&mut buf.as_slice(), |_| frames += 1).unwrap();
        assert_eq!((answer, frames), (Response::Busy, 0));
    }

    #[test]
    fn requests_have_a_lower_limit() {
        let mut buf = (MAX_REQUEST + 1).to_le_bytes().to_vec();
        buf.extend_from_slice(b"{}");
        assert!(matches!(
            read_message_up_to::<_, Request>(&mut buf.as_slice(), MAX_REQUEST),
            Err(IpcError::TooLarge(_))
        ));
    }

    #[test]
    fn declared_length_without_data_is_an_error() {
        // A header announcing 1 MB followed by a few bytes: an error, after
        // buffering only what arrived.
        let mut buf = MAX_REQUEST.to_le_bytes().to_vec();
        buf.extend_from_slice(b"{\"type\"");
        assert!(read_message_up_to::<_, Request>(&mut buf.as_slice(), MAX_REQUEST).is_err());
    }

    #[test]
    fn truncated_frame_is_an_error() {
        let mut buf = 100u32.to_le_bytes().to_vec();
        buf.extend_from_slice(b"{\"type\"");
        assert!(read_message::<_, Request>(&mut buf.as_slice()).is_err());
    }
}
