//! `onlyclean-tray`: per-user tray icon and settings window. Runs without
//! privileges and never deletes anything itself: every clean goes through
//! the OnlyClean service over the named pipe.
//!
//! ```text
//! onlyclean-tray                 tray only (started at logon)
//! onlyclean-tray --open          tray + window (Start menu shortcut)
//! onlyclean-tray --elevated ...  internal: elevated copy for one admin request
//! onlyclean-tray --admin-window <page> <hex|->
//!                                internal: elevated settings window, no tray
//!                                icon ("Unlock settings"), with the pending
//!                                settings of the window it replaces
//! ```

#![windows_subsystem = "windows"]

mod app;
mod folder;
mod icon_art;
mod win;

slint::include_modules!();

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    // An elevated process does not inherit our environment: a debug tray on
    // its own pipe passes the name after the other arguments.
    #[cfg(debug_assertions)]
    let dev_pipe = |at: usize| {
        if let (Some("--pipe"), Some(name)) = (arg(at), arg(at + 1)) {
            // SAFETY: still single-threaded, nothing reads the environment yet.
            unsafe { std::env::set_var(onlyclean_ipc::PIPE_NAME_ENV, name) };
        }
    };
    #[cfg(not(debug_assertions))]
    let dev_pipe = |_: usize| {};

    let mode = match arg(0) {
        Some("--elevated") => {
            dev_pipe(2);
            std::process::exit(win::elevated_helper(arg(1).unwrap_or("")) as i32);
        }
        Some("--admin-window") => {
            dev_pipe(3);
            app::Mode::AdminWindow {
                page: arg(1).and_then(|p| p.parse().ok()).unwrap_or(0),
                work: arg(2).and_then(win::config_from_hex),
            }
        }
        _ => {
            win::set_app_id();
            match win::single_instance() {
                win::Instance::Other => return,
                win::Instance::First { open_event } => app::Mode::Tray {
                    open_window: args.iter().any(|a| a == "--open"),
                    open_event,
                },
            }
        }
    };
    if matches!(mode, app::Mode::AdminWindow { .. }) {
        win::set_app_id();
    }
    if let Err(e) = app::run(mode) {
        win::toast(
            "OnlyClean",
            &onlyclean_i18n::t!(
                "Impossibile avviare l'interfaccia: {e}",
                "Cannot start the interface: {e}"
            ),
        );
    }
}
