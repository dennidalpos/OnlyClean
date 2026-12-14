//! `onlyclean-service`: the OnlyClean Windows service (LocalSystem).
//!
//! ```text
//! onlyclean-service                  started by the Service Control Manager
//! onlyclean-service install          register and start (administrator)
//! onlyclean-service uninstall        stop and remove (administrator)
//! onlyclean-service console [opts]   run in the foreground for testing
//!     --data-dir <dir>   data folder (required when not elevated)
//!     --boot             run the boot trigger now
//!     --seconds <n>      stop after n seconds (default: until Enter)
//! ```

mod app;
mod install;
mod log;
mod pipe;
mod tray;
mod win;

use anyhow::{Result, bail};
use app::{App, Event, Paths};
use onlyclean_ipc::SERVICE_NAME;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
    ServiceType, SessionChangeReason,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

define_windows_service!(ffi_service_main, service_main);

fn main() {
    // Reports and messages of the service: language of the system.
    onlyclean_i18n::init_system();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None => service_dispatcher::start(SERVICE_NAME, ffi_service_main).map_err(|e| {
            anyhow::anyhow!(
                "{e}: questo programma è un servizio; usa `install`, `uninstall` o `console`"
            )
        }),
        Some("install") => install::install(),
        Some("uninstall") => install::uninstall(),
        Some("console") => console(&args[1..]),
        Some(other) => Err(anyhow::anyhow!(
            "comando sconosciuto: {other} (install | uninstall | console)"
        )),
    };
    if let Err(e) = result {
        eprintln!("errore: {e:#}");
        std::process::exit(1);
    }
}

/// Starts the pipe server and returns its thread and stop flag.
fn start_pipe(app: &Arc<App>) -> (std::thread::JoinHandle<()>, Arc<AtomicBool>) {
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let app = Arc::clone(app);
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || pipe::serve(app, stop))
    };
    (thread, stop)
}

fn stop_pipe(thread: std::thread::JoinHandle<()>, stop: &AtomicBool) {
    stop.store(true, Ordering::SeqCst);
    pipe::wake();
    let _ = thread.join();
}

fn console(args: &[String]) -> Result<()> {
    let mut data_dir: Option<PathBuf> = None;
    let mut boot = false;
    let mut seconds: Option<u64> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--data-dir" => data_dir = it.next().map(PathBuf::from),
            "--boot" => boot = true,
            "--seconds" => seconds = it.next().and_then(|s| s.parse().ok()),
            other => bail!("opzione sconosciuta: {other}"),
        }
    }
    let elevated = onlyclean_engine::fsx::is_elevated();
    let (dir, hardened) = match data_dir {
        Some(d) => (d, false),
        None if elevated => (Paths::default_dir(), true),
        None => bail!("senza privilegi di amministratore serve --data-dir <cartella di prova>"),
    };
    let paths = Paths::new(dir);
    std::fs::create_dir_all(paths.log.parent().expect("log has a parent"))?;
    log::init(paths.log.clone(), true);
    let (tx, rx) = mpsc::channel();
    let app = Arc::new(App::new(paths, hardened, tx)?);
    log::info(&format!(
        "modalità console, dati in {}",
        app.paths.dir.display()
    ));
    let (pipe_thread, pipe_stop) = start_pipe(&app);

    let stopper = Arc::clone(&app);
    std::thread::spawn(move || {
        match seconds {
            Some(s) => std::thread::sleep(Duration::from_secs(s)),
            None => {
                println!("Premi Invio per fermare.");
                let _ = std::io::stdin().read_line(&mut String::new());
            }
        }
        stopper.stop();
    });
    app.scheduler(rx, boot);
    stop_pipe(pipe_thread, &pipe_stop);
    log::info("fermato");
    Ok(())
}

fn service_main(_arguments: Vec<OsString>) {
    if let Err(e) = run_service() {
        log::error(&format!("il servizio si è fermato per un errore: {e:#}"));
    }
}

fn run_service() -> Result<()> {
    let paths = Paths::new(Paths::default_dir());
    std::fs::create_dir_all(paths.log.parent().expect("log has a parent"))?;
    log::init(paths.log.clone(), false);

    let (tx, rx) = mpsc::channel::<Event>();
    let control_tx = tx.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let control_cancel = Arc::clone(&cancel);
    let handler = move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            control_cancel.store(true, Ordering::SeqCst);
            let _ = control_tx.send(Event::Stop);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::SessionChange(change)
            if change.reason == SessionChangeReason::SessionLogon =>
        {
            let _ = control_tx.send(Event::Logon(change.notification.session_id));
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::SessionChange(_) | ServiceControl::Interrogate => {
            ServiceControlHandlerResult::NoError
        }
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let status = service_control_handler::register(SERVICE_NAME, handler)?;
    let set = |state, accept, exit| {
        status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(exit),
            checkpoint: 0,
            wait_hint: Duration::from_secs(10),
            process_id: None,
        })
    };

    let app = match App::new(paths, true, tx) {
        Ok(app) => Arc::new(app),
        Err(e) => {
            log::error(&format!("avvio: {e}"));
            set(ServiceState::Stopped, ServiceControlAccept::empty(), 1)?;
            return Ok(());
        }
    };
    // The control handler and the engine share one cancel flag.
    let watcher = {
        let app = Arc::clone(&app);
        let cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            while !cancel.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(200));
            }
            app.cancel.store(true, Ordering::SeqCst);
        })
    };
    let (pipe_thread, pipe_stop) = start_pipe(&app);
    set(
        ServiceState::Running,
        ServiceControlAccept::STOP
            | ServiceControlAccept::SHUTDOWN
            | ServiceControlAccept::SESSION_CHANGE,
        0,
    )?;
    log::event(&format!(
        "servizio avviato (versione {})",
        env!("CARGO_PKG_VERSION")
    ));
    // After an install or upgrade: bring back the trays the installer closed.
    {
        let app = Arc::clone(&app);
        std::thread::spawn(move || tray::restart_after_upgrade(&app));
    }

    app.scheduler(rx, false);

    set(ServiceState::StopPending, ServiceControlAccept::empty(), 0)?;
    stop_pipe(pipe_thread, &pipe_stop);
    cancel.store(true, Ordering::SeqCst);
    let _ = watcher.join();
    log::event("servizio fermato");
    set(ServiceState::Stopped, ServiceControlAccept::empty(), 0)?;
    Ok(())
}
