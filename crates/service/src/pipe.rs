//! Named pipe server: one thread accepts connections, one short-lived thread
//! per client reads a request, identifies the caller and answers.

use crate::app::{App, ProgressSink};
use crate::log;
use crate::win::{self, Handle, SecurityDescriptor};
use onlyclean_ipc::{
    IpcError, MAX_REQUEST, Request, Response, pipe_name, read_message_up_to, write_message,
};
use std::fs::File;
use std::io::{Read, Write};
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
/// A client has this long to read the final answer (progress frames are
/// written by the run itself and stop it when the client is gone).
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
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
        Err(e) => return log::error(&format!("pipe security descriptor: {e}")),
    };
    let mut listening = match create_instance(&sd, true) {
        Ok(p) => p,
        Err(e) => {
            return log::error(&format!(
                "cannot create {}: {e} (is another instance running?)",
                pipe_name()
            ));
        }
    };
    log::info(&format!("listening on {}", pipe_name()));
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
                        std::thread::spawn(move || drop(handle_client(&app, client)));
                    }
                    Err(e) => log::warn(&format!("pipe connection: {e}")),
                }
            }
            Err(e) => {
                // Out of instances or resources: serve this client on its own
                // thread like the others, then get a listening instance back,
                // backing off instead of spinning. While an instance of ours
                // is open the name is still ours and a further instance is
                // safe; once none is, only a first instance is (a further one
                // could join a pipe someone else created meanwhile).
                log::error(&format!("new pipe instance: {e}"));
                // True while the instance lent to the client is open. The
                // client thread clears it and closes the instance under the
                // lock, so a check under the same lock cannot be outdated.
                let lent = Arc::new(Mutex::new(true));
                if connected.is_ok() {
                    let app = Arc::clone(&app);
                    let open = Arc::clone(&lent);
                    std::thread::spawn(move || {
                        let file = handle_client(&app, listening);
                        let mut open = open.lock().unwrap_or_else(|e| e.into_inner());
                        drop(file);
                        *open = false;
                    });
                }
                // Otherwise `listening` stays open here until replaced.
                let mut delay = Duration::from_secs(1);
                listening = loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let next = create_instance(&sd, true).or_else(|e| {
                        let open = lent.lock().unwrap_or_else(|e| e.into_inner());
                        if *open {
                            create_instance(&sd, false)
                        } else {
                            Err(e)
                        }
                    });
                    match next {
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

/// Serves one client and gives its instance back, still open: dropping the
/// returned `File` closes it.
fn handle_client(app: &App, pipe: Handle) -> File {
    // Count the connection against its user first. The client process's
    // token is readable at once; impersonation (who is asking, for the
    // permissions) only works after the client has written its request.
    let owner = win::pipe_client_process_sid(pipe.0).unwrap_or_else(|| {
        log::warn(
            "cannot read the SID of the pipe client process: connection counted in the \
             shared \"?\" group",
        );
        "?".into()
    });
    // `File` takes ownership of the handle and closes it.
    let raw = pipe.0;
    std::mem::forget(pipe);
    // SAFETY: `raw` is a valid, owned pipe handle.
    let mut file = unsafe { File::from_raw_handle(raw) };
    let Some(_slot) = Slot::take(&owner) else {
        log::warn(&format!(
            "{owner}: more than {MAX_CONNECTIONS_PER_USER} open connections, refused"
        ));
        let _ = write_response(
            &mut file,
            &Response::Error {
                message: onlyclean_i18n::with_lang(onlyclean_i18n::sid_lang(&owner), || {
                    onlyclean_i18n::pick(
                        "troppe connessioni aperte verso il servizio: riprova tra poco",
                        "too many open connections to the service: try again shortly",
                    )
                })
                .into(),
            },
            RESPONSE_TIMEOUT,
        );
        return file;
    };
    let request = read_request(&mut file, REQUEST_TIMEOUT);
    let Some(caller) = win::pipe_caller(raw) else {
        log::warn("cannot identify the pipe client: connection closed");
        return file;
    };
    // Answers, notes and category names in the caller's language.
    let lang = onlyclean_i18n::sid_lang(&caller.sid);
    let response = onlyclean_i18n::with_lang(lang, || match request {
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
            message: onlyclean_i18n::t!("richiesta non valida: {e}", "invalid request: {e}"),
        },
    });
    // Also the messages of a report, kept in both languages until here.
    let sent = onlyclean_i18n::with_lang(lang, || {
        write_response(&mut file, &response, RESPONSE_TIMEOUT)
    });
    if let Err(e) = sent {
        log::warn(&format!("answer to {}: {e}", caller.name));
    }
    file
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

/// Reads the request, giving up after `timeout`, so a client that connects
/// and sends nothing, or trickles bytes, is dropped.
fn read_request<R: Read>(r: &mut R, timeout: Duration) -> Result<Request, IpcError> {
    let result = with_deadline(timeout, || read_message_up_to(r, MAX_REQUEST))?;
    match result {
        Err(IpcError::Io(e)) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED) => {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("request not received within {} s", timeout.as_secs()),
            )
            .into())
        }
        other => other,
    }
}

/// Writes the final answer, giving up after `timeout`: a client that never
/// reads a large answer cannot keep this thread and its connection slot.
fn write_response<W: Write>(
    w: &mut W,
    response: &Response,
    timeout: Duration,
) -> Result<(), IpcError> {
    match with_deadline(timeout, || write_message(w, response))? {
        Err(IpcError::Io(e)) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED) => {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("answer not read within {} s", timeout.as_secs()),
            )
            .into())
        }
        other => other,
    }
}

/// Runs `op`, blocking I/O of this thread included, for at most `timeout`: a
/// watchdog cancels the thread's synchronous I/O (CancelSynchronousIo) from
/// the deadline until `op` returns, so a blocked read or write fails with
/// ERROR_OPERATION_ABORTED.
fn with_deadline<T>(timeout: Duration, op: impl FnOnce() -> T) -> std::io::Result<T> {
    use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_TERMINATE};
    // SAFETY: opens this very thread; the handle is owned by `Handle`.
    let thread = unsafe { OpenThread(THREAD_TERMINATE, 0, GetCurrentThreadId()) };
    if thread.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let thread = Handle(thread);
    with_deadline_on(&thread, timeout, op)
}

/// Like [`with_deadline`], using a thread handle opened before the target
/// thread starts impersonating a client.
fn with_deadline_on<T>(
    thread: &Handle,
    timeout: Duration,
    op: impl FnOnce() -> T,
) -> std::io::Result<T> {
    use windows_sys::Win32::System::IO::CancelSynchronousIo;
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let watch = Arc::clone(&done);
    let target = thread.0 as usize;
    let watchdog = std::thread::spawn(move || {
        let (lock, wake) = &*watch;
        let deadline = Instant::now() + timeout;
        let mut finished = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let now = Instant::now();
            // Before the deadline wait for `op`; after it, cancel again
            // every 50 ms, in case the thread was between two calls.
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
                // lock is held, so the thread cannot have moved on to other
                // I/O: it marks `op` done under the same lock first.
                unsafe { CancelSynchronousIo(target as _) };
            }
        }
    });
    let result = op();
    {
        let (lock, wake) = &*done;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        wake.notify_one();
    }
    let _ = watchdog.join();
    Ok(result)
}

fn wants_progress(request: &Request) -> bool {
    matches!(request, Request::Scan(r) | Request::Clean(r) if r.progress)
}

/// Writes progress frames to the client. When a write fails or times out,
/// `gone` is set and the run stops.
fn progress_sink(pipe: File) -> ProgressSink {
    progress_sink_with_timeout(pipe, RESPONSE_TIMEOUT)
}

fn progress_sink_with_timeout<W: Write + Send + 'static>(
    pipe: W,
    timeout: Duration,
) -> ProgressSink {
    use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_TERMINATE};
    // Open while this thread still has the service token. Progress callbacks
    // can run while the engine impersonates a user, who may not open this
    // service thread with THREAD_TERMINATE rights for the watchdog.
    // SAFETY: opens the current client-handler thread; `Handle` owns it.
    let raw = unsafe { OpenThread(THREAD_TERMINATE, 0, GetCurrentThreadId()) };
    let thread = (!raw.is_null()).then(|| Arc::new(Mutex::new(Handle(raw))));
    let gone = Arc::new(AtomicBool::new(false));
    if thread.is_none() {
        gone.store(true, Ordering::SeqCst);
    }
    let flag = Arc::clone(&gone);
    let pipe = Mutex::new(pipe);
    ProgressSink {
        send: Arc::new(move |p| {
            if flag.load(Ordering::Relaxed) {
                return;
            }
            let mut pipe = pipe.lock().unwrap_or_else(|e| e.into_inner());
            let Some(thread) = &thread else {
                flag.store(true, Ordering::SeqCst);
                return;
            };
            let thread = thread.lock().unwrap_or_else(|e| e.into_inner());
            let result = with_deadline_on(&thread, timeout, || {
                write_message(&mut *pipe, &Response::Progress(p.clone()))
            });
            if !matches!(result, Ok(Ok(()))) {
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

    fn large_response() -> Response {
        Response::Error {
            message: "x".repeat(1024 * 1024),
        }
    }

    #[test]
    fn unread_response_is_dropped_after_the_timeout() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let start = Instant::now();
        let result = write_response(&mut writer, &large_response(), Duration::from_millis(300));
        assert!(
            matches!(&result, Err(IpcError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut),
            "{result:?}"
        );
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(reader);
    }

    #[test]
    fn read_response_is_written() {
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        let client = std::thread::spawn(move || {
            onlyclean_ipc::read_message::<_, Response>(&mut reader).unwrap()
        });
        write_response(&mut writer, &large_response(), Duration::from_secs(10)).unwrap();
        assert_eq!(client.join().unwrap(), large_response());
    }

    #[test]
    fn stalled_progress_client_is_cancelled() {
        let (_reader, writer) = std::io::pipe().unwrap();
        let sink = progress_sink_with_timeout(writer, Duration::from_millis(300));
        let progress = onlyclean_core::Progress {
            category: "x".repeat(900 * 1024),
            ..Default::default()
        };
        let start = Instant::now();
        (sink.send)(&progress);
        assert!(sink.gone.load(Ordering::SeqCst));
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "progress write was not bounded: {:?}",
            start.elapsed()
        );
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
