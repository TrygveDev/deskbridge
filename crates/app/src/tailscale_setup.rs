//! Installing Tailscale for you, with as few clicks as each OS allows:
//!
//! - Windows: downloads Tailscale's installer (.msi) and runs it with a progress bar. Windows
//!   asks once for permission. If the download fails, winget is tried.
//! - macOS: downloads Tailscale's installer (.pkg) and opens it: the Mac's own installer
//!   walks you through it.
//! - Linux: runs Tailscale's install script with the system's password prompt (pkexec), starts
//!   its service, and lets you manage it without sudo afterwards.
//!
//! All of it comes from tailscale.com over HTTPS.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Idle,
    Downloading { done: u64, total: u64 },
    /// The OS's installer or password prompt is up.
    Installing,
    Done,
    Failed(String),
}

/// What installing takes on this OS, said before you click.
pub fn how() -> &'static str {
    if cfg!(windows) {
        "Deskbridge downloads Tailscale's installer and runs it. Windows asks once for permission: click Yes."
    } else if cfg!(target_os = "macos") {
        "Deskbridge downloads Tailscale's installer and opens it. Click Continue and Install, then enter your Mac's password."
    } else {
        "Deskbridge runs Tailscale's installer. Your computer asks for your password once."
    }
}

/// Whether this OS can install with one click from here.
pub fn can_install() -> bool {
    if cfg!(target_os = "linux") {
        which("pkexec")
    } else {
        cfg!(any(windows, target_os = "macos"))
    }
}

fn which(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

fn url() -> &'static str {
    if cfg!(windows) {
        if cfg!(target_arch = "aarch64") {
            "https://pkgs.tailscale.com/stable/tailscale-setup-latest-arm64.msi"
        } else {
            "https://pkgs.tailscale.com/stable/tailscale-setup-latest-amd64.msi"
        }
    } else if cfg!(target_os = "macos") {
        "https://pkgs.tailscale.com/stable/Tailscale-latest-macos.pkg"
    } else {
        "https://tailscale.com/install.sh"
    }
}

fn file_name() -> &'static str {
    if cfg!(windows) {
        "tailscale-setup.msi"
    } else if cfg!(target_os = "macos") {
        "Tailscale.pkg"
    } else {
        "tailscale-install.sh"
    }
}

fn download(progress: &dyn Fn(u64, u64)) -> Result<PathBuf, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .user_agent(format!("Deskbridge/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut resp = agent.get(url()).call().map_err(|e| format!("Couldn't download Tailscale ({e})"))?;
    let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()?.parse().ok()).unwrap_or(0);
    let dir = std::env::temp_dir().join("deskbridge-tailscale");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(file_name());
    let mut out = std::fs::File::create(&path).map_err(|e| format!("Couldn't save the installer ({e})"))?;
    let mut body = resp.body_mut().with_config().limit(1 << 30).reader();
    let mut buf = vec![0u8; 128 * 1024];
    let mut done = 0u64;
    loop {
        let n = body.read(&mut buf).map_err(|e| format!("The download stopped ({e})"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress(done, total);
    }
    Ok(path)
}

#[cfg(windows)]
fn run(installer: &std::path::Path) -> Result<(), String> {
    // /passive: just a progress bar, no questions. Windows' permission prompt comes first.
    let status = Command::new("msiexec")
        .arg("/i")
        .arg(installer)
        .args(["/passive", "/norestart"])
        .status()
        .map_err(|e| format!("Couldn't start the installer ({e})"))?;
    match status.code() {
        Some(0) | Some(3010) | Some(1641) => Ok(()),
        Some(1602) | Some(1223) => Err("The installer was cancelled. Click Install to try again.".into()),
        Some(c) => Err(format!("The installer stopped (code {c}). Try \"Download it myself\".")),
        None => Err("The installer stopped.".into()),
    }
}

#[cfg(windows)]
fn winget() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let status = Command::new("winget")
        .args(["install", "--id", "tailscale.tailscale", "--exact", "--silent"])
        .args(["--accept-package-agreements", "--accept-source-agreements"])
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|e| format!("Couldn't install Tailscale ({e})"))?;
    if status.success() { Ok(()) } else { Err("Couldn't install Tailscale. Try \"Download it myself\".".into()) }
}

#[cfg(target_os = "macos")]
fn run(installer: &std::path::Path) -> Result<(), String> {
    // The Mac's Installer takes it from here; Deskbridge sees Tailscale once it's there.
    Command::new("open").arg(installer).status().map_err(|e| format!("Couldn't open the installer ({e})"))?;
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn run(script: &std::path::Path) -> Result<(), String> {
    let user = std::env::var("USER").unwrap_or_default();
    // One password prompt for all of it: install, start the service, and let this user run
    // `tailscale up` without sudo (so Deskbridge can sign you in).
    let steps = r#"sh "$0" && systemctl enable --now tailscaled && { [ -z "$1" ] || tailscale set --operator="$1"; }"#;
    let status = Command::new("pkexec")
        .args(["sh", "-c", steps])
        .arg(script)
        .arg(user)
        .status()
        .map_err(|e| format!("Couldn't ask for your password ({e})"))?;
    match status.code() {
        Some(0) => Ok(()),
        Some(126) | Some(127) => Err("The password prompt was closed. Click Install to try again.".into()),
        _ => Err("Tailscale's installer stopped. The commands below do the same by hand.".into()),
    }
}

/// Installs Tailscale in the background; `wake` is called on every change.
#[derive(Clone)]
pub struct Installer {
    progress: Arc<Mutex<Progress>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Installer {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Installer {
        Installer { progress: Arc::new(Mutex::new(Progress::Idle)), wake }
    }

    pub fn progress(&self) -> Progress {
        self.progress.lock().unwrap().clone()
    }

    fn set(&self, p: Progress) {
        *self.progress.lock().unwrap() = p;
        (self.wake)();
    }

    pub fn busy(&self) -> bool {
        matches!(self.progress(), Progress::Downloading { .. } | Progress::Installing)
    }

    pub fn start(&self) {
        if self.busy() {
            return;
        }
        self.set(Progress::Downloading { done: 0, total: 0 });
        let this = self.clone();
        std::thread::Builder::new()
            .name("tailscale-install".into())
            .spawn(move || {
                let told = std::cell::Cell::new(std::time::Instant::now());
                let downloaded = download(&|done, total| {
                    if told.get().elapsed() > Duration::from_millis(100) {
                        told.set(std::time::Instant::now());
                        this.set(Progress::Downloading { done, total });
                    }
                });
                let result = match downloaded {
                    Ok(path) => {
                        this.set(Progress::Installing);
                        run(&path)
                    }
                    #[cfg(windows)]
                    Err(_) => {
                        this.set(Progress::Installing);
                        winget()
                    }
                    #[cfg(not(windows))]
                    Err(e) => Err(e),
                };
                this.set(match result {
                    Ok(()) => Progress::Done,
                    Err(e) => Progress::Failed(e),
                });
            })
            .expect("spawn tailscale-install");
    }
}

#[cfg(test)]
mod tests {
    /// Downloads this OS's Tailscale installer (no install): `cargo test -p deskbridge
    /// downloads_the_installer -- --ignored`.
    #[test]
    #[ignore]
    fn downloads_the_installer() {
        let path = super::download(&|_, _| {}).expect("download");
        let size = std::fs::metadata(&path).unwrap().len();
        eprintln!("{} is {size} bytes", path.display());
        assert!(size > 10_000, "too small: {size}");
        let _ = std::fs::remove_file(path);
    }
}
