//! AWDL off while the PC is connected. AWDL is the Wi-Fi link behind AirDrop, Handoff,
//! Universal Control and Sidecar; while it's up, the Mac's Wi-Fi card leaves the network's
//! channel about twice a second, and what's queued meanwhile waits or is lost. Measured on a
//! MacBook Air (macOS 27.2.1, 5 GHz): with AWDL up, pings to the router spiked to 57-73 ms every
//! ~0.45 s and the PC lost about 2.5 frames a second at only 13 Mbps; with it down, pings stayed
//! under 10 ms and the PC lost nothing at 120 fps.
//!
//! Switching it needs root: `sudo -n /sbin/ifconfig awdl0 down|up`, allowed without a password
//! by a sudoers rule (see the README). A guard process does it, this program again with
//! --awdl-guard, told by the host over a pipe. When the host exits, however it exits, the pipe
//! closes and the guard puts AWDL back as it found it.

use std::io::{BufRead, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

const IFCONFIG: &str = "/sbin/ifconfig";

/// The host's end: tells the guard when the PC is streaming.
pub struct Awdl {
    guard: Mutex<Option<ChildStdin>>,
}

impl Awdl {
    /// Starts the guard. None if it can't run (then AWDL is left alone).
    pub fn start() -> Awdl {
        let guard = std::env::current_exe().ok().and_then(|exe| {
            Command::new(exe).arg("--awdl-guard").stdin(Stdio::piped()).spawn().ok()?.stdin.take()
        });
        if guard.is_none() {
            eprintln!("couldn't start the AWDL guard; AirDrop's Wi-Fi link stays on while streaming");
        }
        Awdl { guard: Mutex::new(guard) }
    }

    /// The PC started (true) or stopped (false) streaming.
    pub fn streaming(&self, on: bool) {
        if let Some(g) = self.guard.lock().unwrap().as_mut() {
            let _ = g.write_all(if on { b"off\n" } else { b"on\n" });
            let _ = g.flush();
        }
    }
}

fn up() -> bool {
    Command::new(IFCONFIG)
        .arg("awdl0")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).lines().next().is_some_and(|l| l.contains("<UP")))
}

fn set(up: bool) -> bool {
    Command::new("sudo")
        .args(["-n", IFCONFIG, "awdl0", if up { "up" } else { "down" }])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

unsafe extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
}

enum Msg {
    Off,
    On,
}

/// `macbridge-host --awdl-guard`: run by `Awdl::start`. Reads "off" and "on" lines until the
/// host goes, then puts AWDL back.
pub fn guard_main() -> i32 {
    // Outlive the host: Ctrl-C in the terminal and `kill` reach both of us, and AWDL must be
    // put back after the host is gone. (SIGHUP 1, SIGINT 2, SIGTERM 15; SIG_IGN is 1.)
    for sig in [1, 2, 15] {
        unsafe { signal(sig, 1) };
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let _ = tx.send(match line.trim() {
                "off" => Msg::Off,
                _ => Msg::On,
            });
        }
        // The host is gone: dropping `tx` says so.
    });
    let mut want_off = false;
    // Whether AWDL is down because of us (so it's ours to put back).
    let mut ours = false;
    let mut warned = false;
    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Msg::Off) => want_off = true,
            Ok(Msg::On) => want_off = false,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if ours && !up() {
                    set(true);
                    eprintln!("AWDL back on (AirDrop, Handoff and Universal Control)");
                }
                return 0;
            }
        }
        // Checked again every 2 s: macOS brings AWDL back up when something asks for it.
        if want_off && up() {
            if set(false) {
                if !ours {
                    eprintln!("AWDL off while streaming, for a steady Wi-Fi link (AirDrop, Handoff and Universal Control pause)");
                }
                ours = true;
            } else if !warned {
                warned = true;
                eprintln!(
                    "couldn't switch AWDL off (it makes the Wi-Fi stutter while streaming); allow it once with:\n  \
                     echo \"$USER ALL=(root) NOPASSWD: /sbin/ifconfig awdl0 down, /sbin/ifconfig awdl0 up\" \
                     | sudo tee /etc/sudoers.d/macbridge-awdl && sudo chmod 440 /etc/sudoers.d/macbridge-awdl"
                );
            }
        } else if !want_off && ours {
            if !up() && set(true) {
                eprintln!("AWDL back on (AirDrop, Handoff and Universal Control)");
            }
            ours = false;
        }
    }
}
