//! Deskbridge: use your other computers from this one (their screen, with this computer's
//! keyboard, mouse and sound), and let them use this one, over Tailscale.
//!
//!     deskbridge [--minimized]       the app: home window, sharing this computer
//!     deskbridge --check-update [--download [--install]]
//!                                    what the updater would find, fetch and install (testing)
//!     deskbridge --view NAME [--fullscreen] [--stats] [--stats-log]
//!                                    a viewer window for the computer NAME (the app starts these)
//!     deskbridge --share-only        just the sharing service, no window (testing): viewers on
//!                                    this computer (loopback) and trusted devices come straight
//!                                    in, nobody else. DESKBRIDGE_SHARE_LOCAL=1 listens on
//!                                    127.0.0.1; DESKBRIDGE_DRY_INPUT=1 logs input, injects none.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod autostart;
mod firewall;
mod host;
mod platform;
mod settings;
mod shell;
mod tailscale;
mod tailscale_setup;
mod ui;
mod update;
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
    let mut share_only = false;
    let mut updated = false;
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
            "--share-only" => share_only = true,
            // Started by the updater: say so.
            "--updated" => updated = true,
            "--check-update" => {
                update::cli();
                return;
            }
            // macOS adds this when launched from Finder.
            a if a.starts_with("-psn_") => {}
            other => eprintln!("ignoring unknown argument {other}"),
        }
    }
    match view {
        Some(v) => viewer::view::run(v),
        None if share_only => share_only_main(),
        None => shell::run(minimized, updated),
    }
}

/// `--share-only`: shares this computer until the process is ended, saying who's viewing.
fn share_only_main() {
    let settings = settings::Settings::load();
    let service = match host::Service::start_headless(&settings) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("can't share: {e}");
            std::process::exit(1);
        }
    };
    let mut last = None;
    loop {
        let state = service.state();
        if last.as_ref() != Some(&state) {
            eprintln!("sharing: {state:?}");
            last = Some(state);
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
