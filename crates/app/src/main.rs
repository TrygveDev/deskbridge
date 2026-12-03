//! Deskbridge: use your other computers from this one (their screen, with this computer's
//! keyboard, mouse and sound), and let them use this one, over Tailscale.
//!
//!     deskbridge [--minimized]       the app: home window, sharing this computer
//!     deskbridge --view NAME [--fullscreen] [--stats] [--stats-log]
//!                                    a viewer window for the computer NAME (the app starts these)

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autostart;
mod host;
mod platform;
mod settings;
mod shell;
mod tailscale;
mod ui;
mod viewer;

fn main() {
    // Runs of this program as a helper, for things one process may not do itself (macOS).
    #[cfg(target_os = "macos")]
    if let Some(code) = host::macos::helper_main() {
        std::process::exit(code);
    }
    let mut args = std::env::args().skip(1);
    let mut view: Option<viewer::view::Args> = None;
    let mut minimized = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--view" => {
                let host = args.next().unwrap_or_default();
                view = Some(viewer::view::Args { host, fullscreen: false, stats: false, stats_log: false });
            }
            "--fullscreen" => view.iter_mut().for_each(|v| v.fullscreen = true),
            "--stats" => view.iter_mut().for_each(|v| v.stats = true),
            "--stats-log" => view.iter_mut().for_each(|v| v.stats_log = true),
            // Started at sign-in: stay out of the way.
            autostart::FLAG => minimized = true,
            // macOS adds this when launched from Finder.
            a if a.starts_with("-psn_") => {}
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    match view {
        Some(v) => viewer::view::run(v),
        None => shell::run(minimized),
    }
}
