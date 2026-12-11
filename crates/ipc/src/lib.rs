//! Protocol between the OnlyClean service and its clients (tray, CLI).
//!
//! Transport: the local named pipe [`PIPE_NAME`], byte mode, one request and
//! one response per connection. Each message is a little-endian `u32` length
//! followed by that many bytes of JSON. The service identifies the caller
//! from the pipe itself, never from the message.

use onlyclean_core::{Config, Level, Report};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

pub const PIPE_NAME: &str = r"\\.\pipe\OnlyClean";
pub const PROTOCOL_VERSION: u32 = 1;
pub const SERVICE_NAME: &str = "OnlyClean";
const MAX_MESSAGE: u32 = 16 * 1024 * 1024;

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
    pub fn label(self) -> &'static str {
        match self {
            Trigger::Boot => "avvio",
            Trigger::Logon => "accesso utente",
            Trigger::Schedule => "pianificata",
            Trigger::LowDisk => "poco spazio",
            Trigger::Manual => "manuale",
        }
    }
}

/// One line of the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    /// Unix time, seconds.
    pub started: u64,
    pub duration_ms: u64,
    pub trigger: Trigger,
    pub dry_run: bool,
    /// Who it ran for: "tutti gli utenti", a user name, ...
    pub scope: String,
    pub files: u64,
    pub bytes: u64,
    pub deleted_files: u64,
    pub deleted_bytes: u64,
    pub locked_files: u64,
    pub errors: u64,
}

impl RunSummary {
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
    History {
        runs: Vec<RunSummary>,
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

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("il servizio OnlyClean non è in esecuzione")]
    NotRunning,
    #[error("il servizio OnlyClean non risponde")]
    Timeout,
    #[error("comunicazione con il servizio")]
    Io(#[from] std::io::Error),
    #[error("messaggio non valido")]
    Json(#[from] serde_json::Error),
    #[error("messaggio troppo grande ({0} byte)")]
    TooLarge(u32),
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
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if len > MAX_MESSAGE {
        return Err(IpcError::TooLarge(len));
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

/// Sends one request to the service and waits for the answer.
pub fn call(request: &Request) -> Result<Response, IpcError> {
    use std::os::windows::fs::OpenOptionsExt;
    // SECURITY_SQOS_PRESENT | SecurityIdentification: the service may learn
    // who we are, but can never act as us.
    const SECURITY_IDENTIFICATION: u32 = 1 << 16;
    const ERROR_PIPE_BUSY: i32 = 231;
    // FILE_GENERIC_READ | FILE_WRITE_DATA: exactly what the pipe ACL grants
    // to users. GENERIC_WRITE would also ask for FILE_CREATE_PIPE_INSTANCE.
    const PIPE_CLIENT_ACCESS: u32 = 0x0012_008B;

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut pipe = loop {
        match std::fs::OpenOptions::new()
            .access_mode(PIPE_CLIENT_ACCESS)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(PIPE_NAME)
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
    write_message(&mut pipe, request)?;
    read_message(&mut pipe)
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
    fn frames_round_trip() {
        let req = Request::Clean(RunRequest {
            level: Some(Level::Deep),
            only: vec!["user_temp".into()],
            all_users: true,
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

    #[test]
    fn truncated_frame_is_an_error() {
        let mut buf = 100u32.to_le_bytes().to_vec();
        buf.extend_from_slice(b"{\"type\"");
        assert!(read_message::<_, Request>(&mut buf.as_slice()).is_err());
    }
}
