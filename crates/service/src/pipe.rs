//! Named pipe server: one thread accepts connections, one short-lived thread
//! per client reads a request, identifies the caller and answers.

use crate::app::{App, ProgressSink};
use crate::log;
use crate::win::{self, Handle, SecurityDescriptor};
use onlyclean_ipc::{
    IpcError, MAX_REQUEST, Request, Response, pipe_name, read_message_up_to, write_message,
};
use std::fs::File;
use std::io::Read;
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

/// SYSTEM, Administrators and the pipe's owner (the process that created
/// it): full control. Interactive users (console and Remote Desktop): read +
/// write data only, so they can talk to the service but cannot create pipe
/// instances of their own (no squatting).
const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;0x12008B;;;IU)";

/// As LocalSystem the pipe gets an explicit SYSTEM owner: clients check it
/// (`onlyclean_ipc::verify_server`) and a standard user cannot fake it. In
/// console mode (not SYSTEM) that owner cannot be assigned, so it is left to
/// the default and debug clients need `ONLYCLEAN_DEV_PIPE=1`.
fn pipe_sddl() -> String {
    if win::running_as_system() {
        format!("O:SY{PIPE_SDDL}")
    } else {
        PIPE_SDDL.to_string()
    }
}

const PIPE_ACCESS_DUPLEX: u32 = 0x3;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x8;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const ERROR_PIPE_CONNECTED: i32 = 535;
const ERROR_OPERATION_ABORTED: i32 = 995;

/// A client has this long to send its whole request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Connections one user (SID) may have open at the same time; more are
/// refused at once, so no one can take every pipe instance.
const MAX_CONNECTIONS_PER_USER: usize = 8;

fn create_instance(sd: &SecurityDescriptor, first: bool) -> std::io::Result<Handle> {
    use windows_sys::Win32::System::Pipes::CreateNamedPipeW;
    let name = win::wide(pipe_name());
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ptr(),
        bInheritHandle: 0,
    };
    let open_mode = PIPE_ACCESS_DUPLEX
        | if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
    // SAFETY: valid name and security attributes for the duration of the call.
    let h = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open_mode,
            PIPE_REJECT_REMOTE_CLIENTS, // byte mode, blocking
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &sa,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Handle(h))
}

fn wait_for_client(pipe: &Handle) -> std::io::Result<()> {
    use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
    // SAFETY: synchronous call on a valid pipe handle.
    if unsafe { ConnectNamedPipe(pipe.0, std::ptr::null_mut()) } != 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED) {
        Ok(())
    } else {
        Err(e)
    }
}

/// Runs until `stop` is set and [`wake`] is called.
pub fn serve(app: Arc<App>, stop: Arc<AtomicBool>) {
    let sd = match SecurityDescriptor::from_sddl(&pipe_sddl()) {
        Ok(sd) => sd,
        Err(e) => return log::error(&format!("descrittore di sicurezza della pipe: {e}")),
    };
    let mut listening = match create_instance(&sd, true) {
        Ok(p) => p,
        Err(e) => {
            return log::error(&format!(
                "impossibile creare {}: {e} (un'altra istanza è attiva?)",
                pipe_name()
            ));
        }
    };
    log::info(&format!("in ascolto su {}", pipe_name()));
    loop {
        let connected = wait_for_client(&listening);
        if stop.load(Ordering::SeqCst) {
            return;
        }
        // Always keep one listening instance alive before handing this one
        // off, so nobody else can ever own the pipe name.
        match create_instance(&sd, false) {
            Ok(next) => {
                let client = std::mem::replace(&mut listening, next);
                match connected {
                    Ok(()) => {
                        let app = Arc::clone(&app);
                        std::thread::spawn(move || handle_client(&app, client));
                    }
                    Err(e) => log::warn(&format!("connessione alla pipe: {e}")),
                }
            }
            Err(e) => {
                // Out of instances or resources: serve this client on its own
                // thread like the others, then get a listening instance back,
                // backing off instead of spinning. While that client's
                // instance is open the name is still ours (a further
                // instance); once it is gone we need a first instance again.
                log::error(&format!("nuova istanza della pipe: {e}"));
                if connected.is_ok() {
                    let app = Arc::clone(&app);
                    std::thread::spawn(move || handle_client(&app, listening));
                }
                let mut delay = Duration::from_secs(1);
                listening = loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    match create_instance(&sd, true).or_else(|_| create_instance(&sd, false)) {
                        Ok(p) => break p,
                        Err(_) => {
                            std::thread::sleep(delay);
                            delay = (delay * 2).min(Duration::from_secs(30));
                        }
                    }
                };
            }
        }
    }
}

fn handle_client(app: &App, pipe: Handle) {
    // Count the connection against its user first. The client process's
    // token is readable at once; impersonation (who is asking, for the
    // permissions) only works after the client has written its request.
    let owner = win::pipe_client_process_sid(pipe.0).unwrap_or_else(|| "?".into());
    // `File` takes ownership of the handle and closes it.
    let raw = pipe.0;
    std::mem::forget(pipe);
    // SAFETY: `raw` is a valid, owned pipe handle.
    let mut file = unsafe { File::from_raw_handle(raw) };
    let Some(_slot) = Slot::take(&owner) else {
        log::warn(&format!(
            "{owner}: più di {MAX_CONNECTIONS_PER_USER} connessioni aperte, rifiutata"
        ));
        let _ = write_message(
            &mut file,
            &Response::Error {
                message: "troppe connessioni aperte verso il servizio: riprova tra poco".into(),
            },
        );
        return;
    };
    let request = read_request(&mut file, REQUEST_TIMEOUT);
    let Some(caller) = win::pipe_caller(raw) else {
        log::warn("client della pipe non identificabile: connessione chiusa");
        return;
    };
    let response = match request {
        Ok(request) => {
            let sink = wants_progress(&request)
                .then(|| file.try_clone().ok())
                .flatten()
                .map(progress_sink);
            app.handle(request, &caller, sink)
        }
        Err(IpcError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => Response::Error {
            message: e.to_string(),
        },
        Err(e) => Response::Error {
            message: format!("richiesta non valida: {e}"),
        },
    };
    if let Err(e) = write_message(&mut file, &response) {
        log::warn(&format!("risposta a {}: {e}", caller.name));
    }
}

/// Open connections per SID, one entry each.
static OPEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// One of a user's connection slots, given back when dropped.
struct Slot(String);

impl Slot {
    fn take(sid: &str) -> Option<Slot> {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        if open.iter().filter(|s| *s == sid).count() >= MAX_CONNECTIONS_PER_USER {
            return None;
        }
        open.push(sid.to_string());
        Some(Slot(sid.to_string()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = open.iter().position(|s| *s == self.0) {
            open.swap_remove(i);
        }
    }
}

/// Reads the request, giving up after `timeout`: a watchdog cancels this
/// thread's blocking read (CancelSynchronousIo) until the read is over, so a
/// client that connects and sends nothing, or trickles bytes, is dropped.
fn read_request<R: Read>(r: &mut R, timeout: Duration) -> Result<Request, IpcError> {
    use windows_sys::Win32::System::IO::CancelSynchronousIo;
    use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_TERMINATE};
    // SAFETY: opens this very thread; the handle is owned by `Handle`.
    let thread = unsafe { OpenThread(THREAD_TERMINATE, 0, GetCurrentThreadId()) };
    if thread.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let thread = Handle(thread);
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let watch = Arc::clone(&done);
    let target = thread.0 as usize;
    let watchdog = std::thread::spawn(move || {
        let (lock, wake) = &*watch;
        let deadline = Instant::now() + timeout;
        let mut finished = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            // Before the deadline wait for the read; after it, cancel again
            // every 50 ms, in case the reader was between two reads.
            let wait = deadline
                .saturating_duration_since(now)
                .max(Duration::from_millis(50));
            finished = wake
                .wait_timeout_while(finished, wait, |f| !*f)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            if *finished {
                return;
            }
            if Instant::now() >= deadline {
                // SAFETY: the handle outlives this thread (joined below). The
                // lock is held, so the reader cannot have moved on to other
                // I/O: it marks the read done under the same lock first.
                unsafe { CancelSynchronousIo(target as _) };
            }
        }
    });
    let result = read_message_up_to(r, MAX_REQUEST);
    {
        let (lock, wake) = &*done;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        wake.notify_one();
    }
    let _ = watchdog.join();
    drop(thread);
    match result {
        Err(IpcError::Io(e)) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED) => {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("richiesta non ricevuta entro {} s", timeout.as_secs()),
            )
            .into())
        }
        other => other,
    }
}

fn wants_progress(request: &Request) -> bool {
    matches!(request, Request::Scan(r) | Request::Clean(r) if r.progress)
}

/// Writes progress frames to the client. When a write fails the client is
/// gone (closed, crashed, Ctrl+C): `gone` is set and the run stops.
fn progress_sink(pipe: File) -> ProgressSink {
    let gone = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&gone);
    let pipe = Mutex::new(pipe);
    ProgressSink {
        send: Arc::new(move |p| {
            if flag.load(Ordering::Relaxed) {
                return;
            }
            let mut pipe = pipe.lock().unwrap_or_else(|e| e.into_inner());
            if write_message(&mut *pipe, &Response::Progress(p.clone())).is_err() {
                flag.store(true, Ordering::SeqCst);
            }
        }),
        gone,
    }
}

/// Unblocks the accept loop after `stop` was set.
pub fn wake() {
    use std::os::windows::fs::OpenOptionsExt;
    // Same rights as a normal client, so it also works in console mode.
    let _ = std::fs::OpenOptions::new()
        .access_mode(0x0012_008B)
        .open(pipe_name());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_client_is_dropped_after_the_timeout() {
        let (mut reader, writer) = std::io::pipe().unwrap();
        let start = Instant::now();
        let result = read_request(&mut reader, Duration::from_millis(300));
        assert!(result.is_err(), "{result:?}");
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(writer);
    }

    #[test]
    fn trickling_client_is_dropped_after_the_timeout() {
        use std::io::Write;
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        let feeder = std::thread::spawn(move || {
            // A header announcing 100 bytes, then one byte every 100 ms.
            let _ = writer.write_all(&100u32.to_le_bytes());
            for _ in 0..40 {
                if writer.write_all(b" ").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let start = Instant::now();
        assert!(read_request(&mut reader, Duration::from_millis(300)).is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
        drop(reader);
        feeder.join().unwrap();
    }

    #[test]
    fn prompt_request_is_read() {
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        write_message(&mut writer, &Request::Resume).unwrap();
        let request = read_request(&mut reader, Duration::from_secs(5)).unwrap();
        assert_eq!(request, Request::Resume);
    }

    #[test]
    fn connections_are_limited_per_user() {
        let sid = "S-1-5-21-1-2-3-4242";
        let slots: Vec<Slot> = (0..MAX_CONNECTIONS_PER_USER)
            .map(|_| Slot::take(sid).unwrap())
            .collect();
        assert!(Slot::take(sid).is_none());
        assert!(Slot::take("S-1-5-21-1-2-3-4243").is_some());
        drop(slots);
        assert!(Slot::take(sid).is_some());
    }
}
