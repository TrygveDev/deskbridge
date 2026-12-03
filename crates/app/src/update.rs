//! Updates from GitHub Releases: find a newer release, download this OS's package, check it
//! against the release's SHA256SUMS.txt, install it and start the new version.
//!
//! - Windows: runs the release's setup with `/VERYSILENT /UPDATE`. It closes Deskbridge,
//!   installs over it and starts it again with `--updated`.
//! - macOS: copies the app out of the release's .dmg next to the running one, then a small
//!   script swaps the two once this process has quit and opens the new one. If this copy is
//!   signed by a developer, the new one must be signed by the same developer.
//! - Linux: a .deb install is updated with `pkexec apt-get install` (the system asks for your
//!   password); a copy from the tarball replaces its own binary.
//!
//! A copy that wasn't installed (a development build, the portable zip) only says there's an
//! update and links to it.
//!
//! For testing: `DESKBRIDGE_UPDATE_FEED` points the check at another release list,
//! `DESKBRIDGE_VERSION` pretends to be another version, and `DESKBRIDGE_UPDATE_KIND`
//! (windows, mac, deb, tarball) pretends to be an installed copy.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const FEED: &str = "https://api.github.com/repos/TrygveDev/deskbridge/releases?per_page=20";

/// How often to look while the app runs.
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// A release newer than this one, with this OS's package.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// The release page, for "What's new".
    pub page: String,
    pub notes: String,
    asset: Asset,
    sums: Asset,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Not looked yet.
    Idle,
    Checking,
    UpToDate,
    /// Newer, not downloaded (downloads are off, or this copy can't install it).
    Available(Release),
    Downloading { release: Release, done: u64, total: u64 },
    /// Downloaded and checked: installs when you restart.
    Ready { release: Release, file: PathBuf },
    Installing(Release),
    /// Installing has started: quit now, the new version starts by itself.
    Restarting,
    Failed(String),
}

/// The version running now.
pub fn current() -> Version {
    let v = std::env::var("DESKBRIDGE_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
    Version::parse(&v).unwrap_or_else(|_| Version::new(0, 0, 0))
}

/// What kind of copy this is, which decides the package and how it's installed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    WindowsSetup,
    MacApp,
    LinuxDeb,
    LinuxTarball,
    /// A development build or the portable zip: can't update itself.
    Manual,
}

pub fn kind() -> Kind {
    // For testing the app's update screens with a development build.
    match std::env::var("DESKBRIDGE_UPDATE_KIND").as_deref() {
        Ok("windows") => return Kind::WindowsSetup,
        Ok("mac") => return Kind::MacApp,
        Ok("deb") => return Kind::LinuxDeb,
        Ok("tarball") => return Kind::LinuxTarball,
        _ => {}
    }
    let Ok(exe) = std::env::current_exe() else { return Kind::Manual };
    if cfg!(windows) {
        // Installed by the setup: its uninstaller sits beside the app.
        if exe.parent().is_some_and(|d| d.join("unins000.exe").exists()) { Kind::WindowsSetup } else { Kind::Manual }
    } else if cfg!(target_os = "macos") {
        if mac_bundle(&exe).is_some() { Kind::MacApp } else { Kind::Manual }
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        if exe.starts_with("/usr/") {
            Kind::LinuxDeb
        } else if exe.parent().is_some_and(|d| d.join("deskbridge.desktop").exists()) {
            Kind::LinuxTarball
        } else {
            Kind::Manual
        }
    } else {
        Kind::Manual
    }
}

/// Which of a release's files this copy wants.
fn wants(kind: Kind, name: &str) -> bool {
    match kind {
        Kind::WindowsSetup => name.ends_with("-windows-x64-setup.exe"),
        Kind::MacApp => name.ends_with("-macos-universal.dmg"),
        Kind::LinuxDeb => name.ends_with("_amd64.deb"),
        Kind::LinuxTarball => name.ends_with("-linux-x86_64.tar.gz"),
        Kind::Manual => {
            if cfg!(windows) {
                name.ends_with("-windows-x64-setup.exe")
            } else if cfg!(target_os = "macos") {
                name.ends_with("-macos-universal.dmg")
            } else {
                name.ends_with("_amd64.deb")
            }
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .user_agent(format!("Deskbridge/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// The newest release that's newer than this one and has a package for this copy.
/// Pre-releases count only when this is one.
pub fn check() -> Result<Option<Release>, String> {
    let feed = std::env::var("DESKBRIDGE_UPDATE_FEED").unwrap_or_else(|_| FEED.to_string());
    let mut resp = agent()
        .get(&feed)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Couldn't reach GitHub ({e})"))?;
    let text = resp.body_mut().read_to_string().map_err(|e| format!("Couldn't read the release list ({e})"))?;
    let list: Vec<GhRelease> = serde_json::from_str(&text).map_err(|e| format!("Unexpected release list ({e})"))?;
    Ok(pick(list, &current(), kind()))
}

fn pick(list: Vec<GhRelease>, cur: &Version, kind: Kind) -> Option<Release> {
    let pre_ok = !cur.pre.is_empty();
    list.into_iter()
        .filter(|r| !r.draft && (pre_ok || !r.prerelease))
        .filter_map(|r| {
            let version = Version::parse(r.tag_name.trim_start_matches('v')).ok()?;
            if version <= *cur || (!pre_ok && !version.pre.is_empty()) {
                return None;
            }
            let asset = r.assets.iter().find(|a| wants(kind, &a.name))?.clone();
            let sums = r.assets.iter().find(|a| a.name == "SHA256SUMS.txt")?.clone();
            Some(Release { version, page: r.html_url, notes: r.body.unwrap_or_default(), asset, sums })
        })
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// Where downloads go.
fn folder() -> Result<PathBuf, String> {
    let dir = crate::settings::dir().ok_or("No folder for downloads")?.join("updates");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make {} ({e})", dir.display()))?;
    Ok(dir)
}

/// Downloads the package, reporting progress, and checks its SHA-256 against the release's
/// list. A file already downloaded and correct is used as is.
fn download(r: &Release, progress: &dyn Fn(u64, u64)) -> Result<PathBuf, String> {
    let agent = agent();
    let mut resp = agent.get(&r.sums.browser_download_url).call().map_err(|e| format!("Couldn't download the checksums ({e})"))?;
    let sums = resp.body_mut().read_to_string().map_err(|e| format!("Couldn't read the checksums ({e})"))?;
    let want = expected_sha256(&sums, &r.asset.name).ok_or("The release's checksums don't list this package")?;

    let dir = folder()?;
    // Anything else in there is an older download.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy() != r.asset.name {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let file = dir.join(&r.asset.name);
    if file.exists() && sha256_file(&file).as_deref() == Ok(want.as_str()) {
        progress(r.asset.size, r.asset.size);
        return Ok(file);
    }
    let part = dir.join(format!("{}.part", r.asset.name));
    let mut resp = agent
        .get(&r.asset.browser_download_url)
        .config()
        .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
        .build()
        .call()
        .map_err(|e| format!("Couldn't download the update ({e})"))?;
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok()?.parse().ok())
        .unwrap_or(r.asset.size);
    let mut body = resp.body_mut().with_config().limit(u64::MAX).reader();
    let mut out = std::fs::File::create(&part).map_err(|e| format!("Couldn't save the update ({e})"))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let mut told = Instant::now();
    loop {
        let n = body.read(&mut buf).map_err(|e| format!("The download stopped ({e})"))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| format!("Couldn't save the update ({e})"))?;
        done += n as u64;
        if told.elapsed() > Duration::from_millis(100) {
            progress(done, total);
            told = Instant::now();
        }
    }
    out.sync_all().ok();
    drop(out);
    progress(done, total);
    let got = hex(&hash.finalize());
    if got != want {
        let _ = std::fs::remove_file(&part);
        return Err("The download doesn't match the release's checksum, so it wasn't installed".into());
    }
    std::fs::rename(&part, &file).map_err(|e| format!("Couldn't save the update ({e})"))?;
    Ok(file)
}

/// The SHA-256 for `name` in a `sha256sum` listing.
fn expected_sha256(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && hash.len() == 64).then(|| hash.to_ascii_lowercase())
    })
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    std::io::copy(&mut f, &mut hash).map_err(|e| e.to_string())?;
    Ok(hex(&hash.finalize()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Starts installing `file`. On success the caller quits at once; the new version starts by
/// itself.
fn install(file: &Path) -> Result<(), String> {
    match kind() {
        Kind::WindowsSetup => install_windows(file),
        Kind::MacApp => install_mac(file),
        Kind::LinuxDeb => install_deb(file),
        Kind::LinuxTarball => install_tarball(file),
        Kind::Manual => Err("This copy wasn't installed, so it can't update itself".into()),
    }
}

fn install_windows(file: &Path) -> Result<(), String> {
    let args = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE"];
    match Command::new(file).args(args).spawn() {
        Ok(_) => Ok(()),
        // Installed for all users: the setup needs an administrator, so ask Windows to elevate it.
        Err(e) if e.raw_os_error() == Some(740) => {
            let script = format!(
                "Start-Process -FilePath '{}' -ArgumentList '{}' -Verb RunAs",
                file.display().to_string().replace('\'', "''"),
                args.join(" ")
            );
            Command::new("powershell")
                .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
                .status()
                .map_err(|e| format!("Couldn't start the installer ({e})"))
                .and_then(|s| if s.success() { Ok(()) } else { Err("The installer wasn't allowed to run".into()) })
        }
        Err(e) => Err(format!("Couldn't start the installer ({e})")),
    }
}

/// The .app this executable is inside of.
fn mac_bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

/// The developer team that signed an app, if a developer did (not ad hoc).
fn mac_team(app: &Path) -> Option<String> {
    let out = Command::new("codesign").args(["-dv", "--verbose=2"]).arg(app).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    text.lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != "not set")
        .map(str::to_string)
}

fn install_mac(dmg: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let app = mac_bundle(&exe).ok_or("Not running from an app")?;
    let parent = app.parent().ok_or("No folder around the app")?;
    // Can we write next to it? (A standard user can't in /Applications.)
    let probe = parent.join(".deskbridge-write-test");
    std::fs::write(&probe, b"").map_err(|_| format!("Deskbridge can't replace itself in {}", parent.display()))?;
    let _ = std::fs::remove_file(&probe);

    let work = folder()?.join("mount");
    let _ = Command::new("hdiutil").args(["detach", "-quiet", "-force"]).arg(&work).status();
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let ok = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-quiet", "-mountpoint"])
        .arg(&work)
        .arg(dmg)
        .status()
        .map_err(|e| format!("Couldn't open the disk image ({e})"))?;
    if !ok.success() {
        return Err("Couldn't open the disk image".into());
    }
    let detach = || {
        let _ = Command::new("hdiutil").args(["detach", "-quiet", "-force"]).arg(&work).status();
    };
    let new_app = work.join("Deskbridge.app");
    if !new_app.exists() {
        detach();
        return Err("The disk image has no Deskbridge.app".into());
    }
    // Signed by a developer now? Then the update must be signed by the same one, and intact.
    if let Some(team) = mac_team(&app) {
        let intact = Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&new_app).status();
        if !matches!(intact, Ok(s) if s.success()) || mac_team(&new_app).as_deref() != Some(team.as_str()) {
            detach();
            return Err("The update isn't signed by the same developer, so it wasn't installed".into());
        }
    }
    let staged = parent.join(".Deskbridge-update.app");
    let _ = std::fs::remove_dir_all(&staged);
    let copied = Command::new("ditto").arg(&new_app).arg(&staged).status();
    detach();
    if !matches!(copied, Ok(s) if s.success()) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err("Couldn't copy the new version".into());
    }
    let old = parent.join(".Deskbridge-old.app");
    // Wait for this process to end, swap, open the new one (putting the old back if the swap fails).
    let script = r#"
        while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
        rm -rf "$4"
        if mv "$2" "$4" && mv "$3" "$2"; then rm -rf "$4"; else mv "$4" "$2"; fi
        open "$2" --args --updated
    "#;
    Command::new("/bin/sh")
        .args(["-c", script, "deskbridge-update"])
        .arg(std::process::id().to_string())
        .arg(&app)
        .arg(&staged)
        .arg(&old)
        .spawn()
        .map_err(|e| format!("Couldn't start the update ({e})"))?;
    Ok(())
}

fn relaunch() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // A replaced binary shows up as "(deleted)" in /proc; the path itself is what's new.
    let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"));
    let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec "$2" --updated"#;
    Command::new("/bin/sh")
        .args(["-c", script, "deskbridge-update"])
        .arg(std::process::id().to_string())
        .arg(&exe)
        .spawn()
        .map_err(|e| format!("Couldn't restart Deskbridge ({e})"))?;
    Ok(())
}

fn install_deb(deb: &Path) -> Result<(), String> {
    // pkexec shows the system's password prompt; apt-get resolves any new dependencies.
    let status = Command::new("pkexec")
        .args(["apt-get", "install", "-y", "--allow-downgrades"])
        .arg(deb)
        .status()
        .map_err(|e| format!("Couldn't ask for permission to install ({e})"))?;
    if !status.success() {
        return Err("The update wasn't installed (the password prompt was closed, or apt failed)".into());
    }
    relaunch()
}

fn install_tarball(tgz: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"));
    let dir = exe.parent().ok_or("No folder around the app")?;
    let work = folder()?.join("unpacked");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let ok = Command::new("tar").arg("-xzf").arg(tgz).arg("-C").arg(&work).status().map_err(|e| e.to_string())?;
    if !ok.success() {
        return Err("Couldn't unpack the update".into());
    }
    let top = std::fs::read_dir(&work)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("deskbridge").is_file())
        .ok_or("The update has no deskbridge in it")?;
    // Copy beside, then rename over: the running program keeps its old file until it quits.
    let staged = dir.join(".deskbridge.new");
    std::fs::copy(top.join("deskbridge"), &staged).map_err(|e| format!("Couldn't write to {} ({e})", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755));
    }
    std::fs::rename(&staged, &exe).map_err(|e| format!("Couldn't replace {} ({e})", exe.display()))?;
    for extra in ["deskbridge.desktop", "deskbridge.png", "README.md", "LICENSE"] {
        let _ = std::fs::copy(top.join(extra), dir.join(extra));
    }
    let _ = std::fs::remove_dir_all(&work);
    relaunch()
}

/// Checks, downloads and installs in the background, and says what it's doing.
#[derive(Clone)]
pub struct Updater {
    status: Arc<Mutex<Status>>,
    busy: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Updater {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Updater {
        Updater { status: Arc::new(Mutex::new(Status::Idle)), busy: Arc::new(AtomicBool::new(false)), wake }
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    fn set(&self, s: Status) {
        *self.status.lock().unwrap() = s;
        (self.wake)();
    }

    /// Whether this copy can install updates itself.
    pub fn can_install() -> bool {
        kind() != Kind::Manual
    }

    /// Looks for a newer version; with `fetch`, downloads it too. Does nothing while busy.
    pub fn check(&self, fetch: bool) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        // Keep a finished download rather than flashing "Checking".
        if !matches!(self.status(), Status::Ready { .. }) {
            self.set(Status::Checking);
        }
        let this = self.clone();
        std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                match check() {
                    Ok(None) => this.set(Status::UpToDate),
                    Ok(Some(r)) => {
                        let same_ready = matches!(&this.status(), Status::Ready { release, .. } if release.version == r.version);
                        if same_ready {
                        } else if fetch && Updater::can_install() {
                            this.fetch(r);
                        } else {
                            this.set(Status::Available(r));
                        }
                    }
                    Err(e) => this.set(Status::Failed(e)),
                }
                this.busy.store(false, Ordering::SeqCst);
            })
            .expect("spawn update");
    }

    /// Downloads a release found earlier.
    pub fn download(&self) {
        let Status::Available(r) = self.status() else { return };
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let this = self.clone();
        std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                this.fetch(r);
                this.busy.store(false, Ordering::SeqCst);
            })
            .expect("spawn update");
    }

    fn fetch(&self, r: Release) {
        self.set(Status::Downloading { release: r.clone(), done: 0, total: r.asset.size });
        let progress = |done, total| self.set(Status::Downloading { release: r.clone(), done, total });
        match download(&r, &progress) {
            Ok(file) => self.set(Status::Ready { release: r, file }),
            Err(e) => self.set(Status::Failed(e)),
        }
    }

    /// Installs a downloaded update (in the background: Linux asks for a password). The status
    /// becomes `Restarting` when it's time to quit.
    pub fn install(&self) {
        let Status::Ready { release, file } = self.status() else { return };
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        self.set(Status::Installing(release));
        let this = self.clone();
        std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                match install(&file) {
                    Ok(()) => this.set(Status::Restarting),
                    Err(e) => this.set(Status::Failed(e)),
                }
                this.busy.store(false, Ordering::SeqCst);
            })
            .expect("spawn update");
    }
}

/// `deskbridge --check-update [--download [--install]]`: what the app would find, fetch and
/// install, for testing (CI runs a whole update this way).
pub fn cli() {
    println!("this is {} ({:?})", current(), kind());
    match check() {
        Ok(None) => println!("up to date"),
        Ok(Some(r)) => {
            println!("newer: {} ({}), package {}", r.version, r.page, r.asset.name);
            if std::env::args().any(|a| a == "--download") {
                match download(&r, &|d, t| eprint!("\r{d} / {t} bytes")) {
                    Ok(f) => {
                        println!("\ndownloaded and checked: {}", f.display());
                        if std::env::args().any(|a| a == "--install") {
                            match install(&f) {
                                Ok(()) => println!("installing; the new version starts by itself"),
                                Err(e) => println!("install failed: {e}"),
                            }
                        }
                    }
                    Err(e) => println!("\nfailed: {e}"),
                }
            }
        }
        Err(e) => println!("failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, pre: bool, names: &[&str]) -> GhRelease {
        GhRelease {
            tag_name: tag.into(),
            html_url: format!("https://example.com/{tag}"),
            body: None,
            draft: false,
            prerelease: pre,
            assets: names
                .iter()
                .chain(["SHA256SUMS.txt"].iter())
                .map(|n| Asset { name: n.to_string(), browser_download_url: format!("https://example.com/{n}"), size: 1 })
                .collect(),
        }
    }

    #[test]
    fn picks_the_newest_stable_release_with_a_package() {
        let v = |s| Version::parse(s).unwrap();
        let list = || {
            vec![
                rel("v0.3.0-beta.1", true, &["Deskbridge-0.3.0-beta.1-windows-x64-setup.exe"]),
                rel("v0.2.2", false, &["deskbridge_0.2.2_amd64.deb"]),
                rel("v0.2.1", false, &["Deskbridge-0.2.1-windows-x64-setup.exe", "deskbridge_0.2.1_amd64.deb"]),
                rel("v0.2.0", false, &["Deskbridge-0.2.0-windows-x64-setup.exe"]),
            ]
        };
        let win = pick(list(), &v("0.2.0"), Kind::WindowsSetup).unwrap();
        assert_eq!(win.version, v("0.2.1"));
        assert_eq!(win.asset.name, "Deskbridge-0.2.1-windows-x64-setup.exe");
        assert_eq!(pick(list(), &v("0.2.0"), Kind::LinuxDeb).unwrap().version, v("0.2.2"));
        assert!(pick(list(), &v("0.2.1"), Kind::WindowsSetup).is_none());
        // A beta tester gets betas.
        assert_eq!(pick(list(), &v("0.3.0-alpha.1"), Kind::WindowsSetup).unwrap().version, v("0.3.0-beta.1"));
        assert!(pick(list(), &v("0.2.0"), Kind::MacApp).is_none());
    }

    #[test]
    fn reads_sha256sum_listings() {
        let h = "a".repeat(64);
        let sums = format!("{h}  Deskbridge-0.2.1-windows-x64-setup.exe\n{}  other\n", "b".repeat(64));
        assert_eq!(expected_sha256(&sums, "Deskbridge-0.2.1-windows-x64-setup.exe"), Some(h.clone()));
        assert_eq!(expected_sha256(&format!("{h} *x.dmg"), "x.dmg"), Some(h));
        assert_eq!(expected_sha256(&sums, "missing"), None);
    }
}
