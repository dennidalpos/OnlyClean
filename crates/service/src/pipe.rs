//! Named pipe server: one thread accepts connections, one short-lived thread
//! per client reads a request, identifies the caller and answers.

use crate::app::{App, ProgressSink};
use crate::log;
use crate::win::{self, Handle, SecurityDescriptor};
use onlyclean_ipc::{Request, Response, pipe_name, read_message, write_message};
use std::fs::File;
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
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
                // Serve this client here, then start over with a new first
                // instance, backing off instead of spinning.
                log::error(&format!("nuova istanza della pipe: {e}"));
                if connected.is_ok() {
                    handle_client(&app, listening);
                }
                let mut delay = Duration::from_secs(1);
                listening = loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    match create_instance(&sd, true) {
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
    let Some(caller) = win::pipe_caller(pipe.0) else {
        log::warn("client della pipe non identificabile: connessione chiusa");
        return;
    };
    // `File` takes ownership of the handle and closes it.
    let raw = pipe.0;
    std::mem::forget(pipe);
    // SAFETY: `raw` is a valid, owned pipe handle.
    let mut file = unsafe { File::from_raw_handle(raw) };
    let response = match read_message::<_, Request>(&mut file) {
        Ok(request) => {
            let sink = wants_progress(&request)
                .then(|| file.try_clone().ok())
                .flatten()
                .map(progress_sink);
            app.handle(request, &caller, sink)
        }
        Err(e) => Response::Error {
            message: format!("richiesta non valida: {e}"),
        },
    };
    if let Err(e) = write_message(&mut file, &response) {
        log::warn(&format!("risposta a {}: {e}", caller.name));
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
