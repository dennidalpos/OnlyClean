//! `onlyclean-tray`: per-user tray icon and settings window. Runs without
//! privileges and never deletes anything itself: every clean goes through
//! the OnlyClean service over the named pipe.
//!
//! ```text
//! onlyclean-tray                 tray only (started at logon)
//! onlyclean-tray --open          tray + window (Start menu shortcut)
//! onlyclean-tray --elevated ...  internal: elevated copy for one admin request
//! ```

#![windows_subsystem = "windows"]

mod app;
mod folder;
mod icon_art;
mod win;

slint::include_modules!();

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--elevated") {
        let hex = args.get(1).map(String::as_str).unwrap_or("");
        // An elevated process does not inherit our environment: a debug tray
        // on its own pipe passes the name after the request.
        #[cfg(debug_assertions)]
        if let (Some("--pipe"), Some(name)) = (args.get(2).map(String::as_str), args.get(3)) {
            // SAFETY: still single-threaded, nothing reads the environment yet.
            unsafe { std::env::set_var(onlyclean_ipc::PIPE_NAME_ENV, name) };
        }
        std::process::exit(win::elevated_helper(hex) as i32);
    }
    let open_window = args.iter().any(|a| a == "--open");

    win::set_app_id();
    let open_event = match win::single_instance() {
        win::Instance::Other => return,
        win::Instance::First { open_event } => open_event,
    };
    if let Err(e) = app::run(open_window, open_event) {
        win::toast(
            "OnlyClean",
            &onlyclean_i18n::t!(
                "Impossibile avviare l'interfaccia: {e}",
                "Cannot start the interface: {e}"
            ),
        );
    }
}
