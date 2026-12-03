//! What Tailscale knows, from its command-line tool: whether it's installed, running and
//! signed in; this device and the others on the tailnet; who is behind an address (for the
//! "allow?" question); and whether a peer is reached directly or through a relay (a relay
//! adds tens of ms: worth a warning).
//!
//! Deskbridge has no accounts, codes or encryption of its own: Tailscale connects only your
//! own devices (and those shared with you), encrypts everything, and says who each one is.

use std::net::IpAddr;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::viewer::state::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub name: String,
    /// MagicDNS name, without the trailing dot.
    pub dns: String,
    pub os: String,
    pub online: bool,
    pub ips: Vec<IpAddr>,
    /// Reached peer to peer (else through `relay`).
    pub direct: bool,
    pub relay: String,
    /// Tailscale's stable node ID.
    pub id: String,
    /// The owner's login, when Tailscale says (shared-in devices have someone else's).
    pub user: String,
}

impl Peer {
    /// The name to connect by: the short MagicDNS name.
    pub fn host(&self) -> String {
        self.dns.split('.').next().filter(|s| !s.is_empty()).unwrap_or(&self.name).to_string()
    }

    /// Phones and tablets can't run Deskbridge.
    pub fn is_computer(&self) -> bool {
        !matches!(self.os.to_ascii_lowercase().as_str(), "ios" | "android" | "tvos")
    }
}

/// Where Tailscale stands on this computer.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// The command-line tool isn't here: install Tailscale.
    NotInstalled,
    /// Installed but the service isn't running.
    Stopped,
    /// Running, not signed in (or the key expired): sign in.
    NeedsLogin { url: Option<String> },
    /// Connected to a tailnet.
    Running(Status),
}

/// The connected tailnet, as seen from here.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    /// This device.
    pub me: Peer,
    /// Whoever signed in here (login name, and display name).
    pub user: String,
    pub user_name: String,
    /// The tailnet's name ("you@gmail.com" or "example.org").
    pub tailnet: String,
    pub peers: Vec<Peer>,
}

#[cfg(windows)]
fn no_window(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    c.creation_flags(NO_WINDOW);
}
#[cfg(not(windows))]
fn no_window(_c: &mut Command) {}

/// The Tailscale CLI, wherever this OS's installer puts it.
pub fn cli_path() -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(windows) {
        &[r"C:\Program Files\Tailscale\tailscale.exe", r"C:\Program Files (x86)\Tailscale\tailscale.exe"]
    } else if cfg!(target_os = "macos") {
        &["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale"]
    } else {
        &["/usr/bin/tailscale", "/usr/local/bin/tailscale", "/usr/sbin/tailscale", "/snap/bin/tailscale"]
    };
    if let Some(p) = candidates.iter().map(PathBuf::from).find(|p| p.exists()) {
        return Some(p);
    }
    // On the PATH?
    let probe = Command::new(if cfg!(windows) { "tailscale.exe" } else { "tailscale" })
        .arg("version")
        .output()
        .ok()
        .filter(|o| o.status.success());
    probe.map(|_| PathBuf::from("tailscale"))
}

fn cli() -> Result<Command> {
    let Some(path) = cli_path() else { bail!("Tailscale isn't installed") };
    let mut c = Command::new(path);
    no_window(&mut c);
    Ok(c)
}

fn status_json() -> Result<serde_json::Value> {
    let out = cli()?.args(["status", "--json"]).output().context("couldn't run tailscale")?;
    serde_json::from_slice(&out.stdout).context("tailscale status")
}

/// Where Tailscale stands here.
pub fn state() -> State {
    match std::env::var("DESKBRIDGE_DEMO").as_deref() {
        Ok("no-tailscale") => return State::NotInstalled,
        Ok("sign-in") => return State::NeedsLogin { url: None },
        Ok(_) => return demo(),
        Err(_) => {}
    }
    if cli_path().is_none() {
        return State::NotInstalled;
    }
    match status_json() {
        Ok(json) => parse_state(&json),
        Err(_) => State::Stopped,
    }
}

fn parse_state(json: &serde_json::Value) -> State {
    let backend = json.get("BackendState").and_then(|v| v.as_str()).unwrap_or_default();
    match backend {
        "Running" => {}
        "NeedsLogin" | "NeedsMachineAuth" => {
            let url = json.get("AuthURL").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
            return State::NeedsLogin { url };
        }
        _ => return State::Stopped,
    }
    let users = json.get("User").and_then(|u| u.as_object());
    let user_of = |p: &serde_json::Value| -> (String, String) {
        let id = p.get("UserID").and_then(|v| v.as_i64()).map(|i| i.to_string()).unwrap_or_default();
        let u = users.and_then(|m| m.get(&id));
        let s = |k: &str| u.and_then(|u| u.get(k)).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        (s("LoginName"), s("DisplayName"))
    };
    let me_json = json.get("Self").cloned().unwrap_or_default();
    let mut me = parse_peer(&me_json);
    let (user, user_name) = user_of(&me_json);
    me.user = user.clone();
    let mut peers: Vec<Peer> = json
        .get("Peer")
        .and_then(|p| p.as_object())
        .map(|m| {
            m.values()
                .map(|v| {
                    let mut p = parse_peer(v);
                    p.user = user_of(v).0;
                    p
                })
                .collect()
        })
        .unwrap_or_default();
    peers.sort_by_key(|p| (!p.online, !p.is_computer(), p.name.to_lowercase()));
    let tailnet = json
        .get("CurrentTailnet")
        .and_then(|t| t.get("Name"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    State::Running(Status { me, user, user_name, tailnet, peers })
}

/// Made-up devices, for screenshots (`DESKBRIDGE_DEMO=1`): no real names or accounts.
fn demo() -> State {
    let peer = |name: &str, os: &str, online: bool, ip: [u8; 4], user: &str| Peer {
        name: name.into(),
        dns: format!("{}.example-tailnet.ts.net", name.to_lowercase().replace(' ', "-")),
        os: os.into(),
        online,
        ips: vec![IpAddr::from(ip)],
        direct: true,
        relay: String::new(),
        id: format!("n{}", name.len()),
        user: user.into(),
    };
    let me = "you@example.com";
    State::Running(Status {
        me: peer("Desk PC", "windows", true, [100, 64, 0, 1], me),
        user: me.into(),
        user_name: "You".into(),
        tailnet: "example.com".into(),
        peers: vec![
            peer("Studio Mac", "macOS", true, [100, 64, 0, 2], me),
            peer("MacBook Air", "macOS", true, [100, 64, 0, 3], me),
            peer("Ubuntu Workstation", "linux", true, [100, 64, 0, 4], me),
            peer("Family PC", "windows", true, [100, 64, 0, 5], "alex@example.com"),
            peer("Old Laptop", "linux", false, [100, 64, 0, 6], me),
            peer("Phone", "iOS", true, [100, 64, 0, 7], me),
        ],
    })
}

/// The other devices on the tailnet, online ones first, by name.
pub fn peers() -> Result<Vec<Peer>> {
    match parse_state(&status_json()?) {
        State::Running(s) => Ok(s.peers),
        _ => bail!("Tailscale isn't connected"),
    }
}

fn parse_peer(v: &serde_json::Value) -> Peer {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    Peer {
        name: s("HostName"),
        dns: s("DNSName").trim_end_matches('.').to_string(),
        os: s("OS"),
        online: v.get("Online").and_then(|x| x.as_bool()).unwrap_or(false),
        ips: v
            .get("TailscaleIPs")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|i| i.as_str()?.parse().ok()).collect())
            .unwrap_or_default(),
        direct: !s("CurAddr").is_empty(),
        relay: s("Relay"),
        id: s("ID"),
        user: String::new(),
    }
}

/// Who is at a tailnet address: Tailscale's answer, so a name in a hello can't be faked.
#[derive(Clone, Debug, PartialEq)]
pub struct Whois {
    pub node_id: String,
    /// The device's name.
    pub name: String,
    pub os: String,
    /// Its owner's login and display name.
    pub user: String,
    pub user_name: String,
}

/// Asks Tailscale who is at `ip`. Fails for addresses outside the tailnet.
pub fn whois(ip: IpAddr) -> Result<Whois> {
    if !is_tailnet(ip) {
        bail!("{ip} isn't a Tailscale address");
    }
    let out = cli()?.args(["whois", "--json", &ip.to_string()]).output().context("couldn't run tailscale")?;
    if !out.status.success() {
        bail!("Tailscale doesn't know {ip}");
    }
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).context("tailscale whois")?;
    parse_whois(&json)
}

fn parse_whois(json: &serde_json::Value) -> Result<Whois> {
    let node = json.get("Node").context("no node")?;
    let profile = json.get("UserProfile");
    let s = |v: Option<&serde_json::Value>, k: &str| {
        v.and_then(|v| v.get(k)).and_then(|x| x.as_str()).unwrap_or_default().to_string()
    };
    let name = node
        .get("ComputedName")
        .and_then(|x| x.as_str())
        .map(String::from)
        .unwrap_or_else(|| s(Some(node), "Name").split('.').next().unwrap_or_default().to_string());
    let os = node.get("Hostinfo").and_then(|h| h.get("OS")).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    Ok(Whois {
        node_id: s(Some(node), "StableID"),
        name,
        os,
        user: s(profile, "LoginName"),
        user_name: s(profile, "DisplayName"),
    })
}

/// This computer's name, as the tailnet knows it (else the OS's).
pub fn this_device_name() -> String {
    if std::env::var_os("DESKBRIDGE_DEMO").is_some() {
        return "Desk PC".into();
    }
    if let State::Running(s) = state() {
        return s.me.name;
    }
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "This computer".into())
}

/// This computer's Tailscale IPv4 address, to listen on.
pub fn this_ip() -> Option<IpAddr> {
    let out = cli().ok()?.args(["ip", "-4"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().next()?.trim().parse().ok()
}

/// Starts Tailscale's sign-in (opening the browser where the OS's app doesn't), or the app.
pub fn sign_in() {
    if cfg!(target_os = "macos") {
        // The Mac app signs in from its own window.
        let _ = Command::new("open").args(["-a", "Tailscale"]).spawn();
        return;
    }
    if cfg!(target_os = "linux") {
        // `tailscale up` needs root unless this user is Tailscale's operator. If it's refused,
        // ask for the password once (pkexec) and make this user the operator while at it.
        std::thread::spawn(|| {
            let Ok(mut c) = cli() else { return };
            let Ok(out) = c.arg("up").output() else { return };
            let err = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
            if !out.status.success() && (err.contains("denied") || err.contains("operator") || err.contains("sudo")) {
                let user = std::env::var("USER").unwrap_or_default();
                if let Some(path) = cli_path() {
                    let _ = Command::new("pkexec").arg(path).args(["up", &format!("--operator={user}")]).status();
                }
            }
        });
        return;
    }
    if let Ok(mut c) = cli() {
        // `tailscale up` prints a login URL and opens it; on Windows the tray app does the rest.
        let _ = c.arg("up").spawn();
    }
}

/// Whether Deskbridge can start Tailscale's sign-in itself (Linux: with the system's password
/// prompt, if this user isn't Tailscale's operator yet).
pub fn can_sign_in() -> bool {
    !cfg!(target_os = "linux")
        || std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("pkexec").is_file()))
}

/// Tailscale in the Mac App Store.
pub const APP_STORE: &str = "macappstore://apps.apple.com/app/tailscale/id1475387142";

/// Starts the Tailscale app (it's installed but not running), or on Linux its service.
pub fn open_app() {
    if cfg!(target_os = "macos") {
        let _ = Command::new("open").args(["-a", "Tailscale"]).spawn();
    } else if cfg!(windows) {
        let gui = PathBuf::from(r"C:\Program Files\Tailscale\tailscale-ipn.exe");
        if gui.exists() {
            let _ = Command::new(gui).spawn();
        }
    } else {
        // Linux: start its service, with the system's password prompt.
        std::thread::spawn(|| {
            let _ = Command::new("pkexec").args(["systemctl", "enable", "--now", "tailscaled"]).status();
        });
    }
}

/// Where to get Tailscale for this OS.
pub fn download_url() -> &'static str {
    if cfg!(windows) {
        "https://tailscale.com/download/windows"
    } else if cfg!(target_os = "macos") {
        "https://tailscale.com/download/mac"
    } else {
        "https://tailscale.com/download/linux"
    }
}

/// Whether an address is a Tailscale one (100.64.0.0/10, fd7a:115c:a1e0::/48).
pub fn is_tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..128).contains(&o[1])
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// How the computer at `ip` is reached.
pub fn path_to(ip: IpAddr, peers: &[Peer]) -> Path {
    if !is_tailnet(ip) {
        return Path::Local;
    }
    match peers.iter().find(|p| p.ips.contains(&ip)) {
        Some(p) if p.direct => Path::Direct,
        Some(p) if !p.relay.is_empty() => Path::Relay(p.relay.clone()),
        _ => Path::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_status_json() {
        let json = r#"{"BackendState":"Running","CurrentTailnet":{"Name":"you@example.com"},
            "Self":{"ID":"nSelf","HostName":"desk-pc","DNSName":"desk-pc.tail1234.ts.net.","OS":"windows","Online":true,
              "TailscaleIPs":["100.100.1.1"],"UserID":7},
            "User":{"7":{"LoginName":"you@example.com","DisplayName":"You"}},
            "Peer":{"nodekey:a":{"ID":"nMac","HostName":"Example-MacBook-Air","DNSName":"macbook-air.tail1234.ts.net.",
            "OS":"macOS","Online":true,"TailscaleIPs":["100.101.102.103","fd7a:115c:a1e0::1"],"CurAddr":"192.168.1.20:41641","Relay":"ams","UserID":7},
            "nodekey:b":{"ID":"nPhone","HostName":"phone","DNSName":"phone.tail1234.ts.net.","OS":"iOS","Online":false,
            "TailscaleIPs":["100.70.0.2"],"CurAddr":"","Relay":"fra","UserID":7}}}"#;
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let State::Running(s) = parse_state(&v) else { panic!("not running") };
        assert_eq!((s.me.name.as_str(), s.user.as_str(), s.tailnet.as_str()), ("desk-pc", "you@example.com", "you@example.com"));
        let mac = s.peers.iter().find(|p| p.os == "macOS").unwrap();
        assert_eq!((mac.host().as_str(), mac.id.as_str(), mac.user.as_str()), ("macbook-air", "nMac", "you@example.com"));
        assert!(!s.peers.iter().find(|p| p.os == "iOS").unwrap().is_computer());
        assert_eq!(path_to("100.101.102.103".parse().unwrap(), &s.peers), Path::Direct);
        assert_eq!(path_to("100.70.0.2".parse().unwrap(), &s.peers), Path::Relay("fra".into()));
        assert_eq!(path_to("127.0.0.1".parse().unwrap(), &s.peers), Path::Local);
    }

    #[test]
    fn reads_login_state_and_whois() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"BackendState":"NeedsLogin","AuthURL":"https://login.tailscale.com/a/x"}"#).unwrap();
        assert_eq!(parse_state(&v), State::NeedsLogin { url: Some("https://login.tailscale.com/a/x".into()) });
        let w: serde_json::Value = serde_json::from_str(
            r#"{"Node":{"StableID":"nMac","Name":"macbook-air.tail1234.ts.net.","ComputedName":"macbook-air",
               "Hostinfo":{"OS":"macOS"}},"UserProfile":{"LoginName":"you@example.com","DisplayName":"You"}}"#,
        )
        .unwrap();
        let who = parse_whois(&w).unwrap();
        assert_eq!((who.node_id.as_str(), who.name.as_str(), who.os.as_str()), ("nMac", "macbook-air", "macOS"));
        assert_eq!(who.user, "you@example.com");
    }
}
