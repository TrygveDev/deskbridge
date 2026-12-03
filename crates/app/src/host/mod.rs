//! Sharing this computer: the service that runs while "Allow remote control" is on.
//!
//! It listens on this computer's Tailscale address only, so only devices on your tailnet can
//! reach it at all. Each new viewer then goes through the gate: Tailscale says which device
//! and whose it is (a name in a hello could be anything; Tailscale's answer can't be faked),
//! trusted devices go straight in, and for anyone else the person at this computer is asked.
//! The platform part (`macos`, `windows`) captures, encodes and takes the input.

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use proto::host::{Approval, HostHandler, HostSession, Peer, StreamInfo, StreamRequest};
use proto::{DEFAULT_PORT, InputEvent};

use crate::settings::{Settings, Trusted};
use crate::tailscale::{self, Whois};

/// How long a question waits for an answer before the viewer is turned away.
const ASK_TIMEOUT: Duration = Duration::from_secs(60);
/// An answer holds this long for the same viewer (it reconnects after a blip, say).
const ANSWER_HOLDS: Duration = Duration::from_secs(60);

/// Someone wants in.
#[derive(Clone, Debug)]
pub struct Request {
    pub id: u64,
    pub addr: SocketAddr,
    /// What the viewer calls itself, and what Tailscale says it is.
    pub name: String,
    pub who: Whois,
    pub os: proto::Os,
    pub at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decision {
    AllowOnce,
    AlwaysAllow,
    Deny,
}

/// The service's state, for the app's window.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Waiting for viewers on this address.
    Listening(IpAddr),
    /// Someone is viewing: their device's name and owner.
    Viewing { name: String, user: String },
}

struct Gate {
    trusted: Mutex<Vec<Trusted>>,
    /// Let devices of this Tailscale user in without asking (the "my own devices" setting).
    own_user: Mutex<Option<String>>,
    pending: Mutex<Option<Request>>,
    answers: Mutex<HashMap<SocketAddr, (Approval, Instant)>>,
    who: Mutex<HashMap<IpAddr, (Whois, Instant)>>,
    next_id: AtomicU64,
    /// Pokes the app's UI (a question, or the viewer changed).
    notify: Box<dyn Fn() + Send + Sync>,
    /// Tests and the test sender connect over loopback; real use never does.
    allow_local: bool,
    /// Nobody is at this computer to ask (`--share-only`): loopback viewers come straight in,
    /// trusted devices too, and anyone else is turned away.
    headless: bool,
}

impl Gate {
    fn whois(&self, ip: IpAddr) -> Result<Whois, String> {
        if let Some((w, at)) = self.who.lock().unwrap().get(&ip)
            && at.elapsed() < Duration::from_secs(60)
        {
            return Ok(w.clone());
        }
        let w = tailscale::whois(ip).map_err(|e| e.to_string())?;
        self.who.lock().unwrap().insert(ip, (w.clone(), Instant::now()));
        Ok(w)
    }

    fn approve(&self, viewer: &Peer) -> Approval {
        let ip = viewer.addr.ip();
        if self.headless && ip.is_loopback() {
            return Approval::Allow;
        }
        let who = if self.allow_local && ip.is_loopback() {
            Whois { node_id: "local".into(), name: viewer.name.clone(), os: String::new(), user: String::new(), user_name: String::new() }
        } else {
            match self.whois(ip) {
                Ok(w) => w,
                Err(_) => return Approval::Deny("Only devices on your Tailscale network can connect".into()),
            }
        };
        if self.trusted.lock().unwrap().iter().any(|t| t.node_id == who.node_id) {
            return Approval::Allow;
        }
        if !who.user.is_empty() && self.own_user.lock().unwrap().as_deref() == Some(who.user.as_str()) {
            return Approval::Allow;
        }
        if let Some((a, at)) = self.answers.lock().unwrap().get(&viewer.addr)
            && at.elapsed() < ANSWER_HOLDS
        {
            return a.clone();
        }
        if self.headless {
            return Approval::Deny("Nobody is at the other computer to let you in".into());
        }
        let mut pending = self.pending.lock().unwrap();
        match pending.as_ref() {
            Some(r) if r.addr == viewer.addr => {
                if r.at.elapsed() > ASK_TIMEOUT {
                    *pending = None;
                    drop(pending);
                    (self.notify)();
                    return Approval::Deny("Nobody answered at the other computer".into());
                }
            }
            // One question at a time; others wait their turn.
            Some(_) => {}
            None => {
                *pending = Some(Request {
                    id: self.next_id.fetch_add(1, Ordering::Relaxed),
                    addr: viewer.addr,
                    name: viewer.name.clone(),
                    who,
                    os: viewer.os,
                    at: Instant::now(),
                });
                drop(pending);
                (self.notify)();
            }
        }
        Approval::Wait
    }
}

/// The gate in front of the platform's handler.
struct Gated {
    gate: Arc<Gate>,
    inner: Arc<dyn HostHandler>,
}

impl HostHandler for Gated {
    fn approve(&self, viewer: &Peer) -> Approval {
        self.gate.approve(viewer)
    }
    fn start(&self, req: &StreamRequest) -> Result<StreamInfo, String> {
        let r = self.inner.start(req);
        (self.gate.notify)();
        r
    }
    fn stop(&self) {
        self.inner.stop();
        (self.gate.notify)();
    }
    fn keyframe(&self) {
        self.inner.keyframe()
    }
    fn set_bitrate(&self, kbps: u32) {
        self.inner.set_bitrate(kbps)
    }
    fn input(&self, e: &InputEvent) {
        self.inner.input(e)
    }
    fn mouse_move(&self, x: u16, y: u16) {
        self.inner.mouse_move(x, y)
    }
    fn audio(&self, enabled: bool, mute: bool) {
        self.inner.audio(enabled, mute)
    }
    fn clipboard(&self, text: String) {
        self.inner.clipboard(text)
    }
}

/// Sharing this computer, while it's on.
pub struct Service {
    session: HostSession,
    gate: Arc<Gate>,
    ip: IpAddr,
}

impl Service {
    /// Starts sharing on this computer's Tailscale address. `notify` pokes the UI.
    /// `me` is whoever is signed in to Tailscale here (for "let my own devices in").
    pub fn start(settings: &Settings, me: &str, notify: Box<dyn Fn() + Send + Sync>) -> Result<Service, String> {
        Service::open(settings, me, notify, false)
    }

    /// Sharing with nobody at this computer to ask (`--share-only`): loopback viewers and
    /// trusted devices only.
    pub fn start_headless(settings: &Settings) -> Result<Service, String> {
        Service::open(settings, "", Box::new(|| {}), true)
    }

    fn open(settings: &Settings, me: &str, notify: Box<dyn Fn() + Send + Sync>, headless: bool) -> Result<Service, String> {
        let local = std::env::var_os("DESKBRIDGE_SHARE_LOCAL").is_some();
        let ip = if local {
            IpAddr::from([127, 0, 0, 1])
        } else {
            tailscale::this_ip().ok_or("Tailscale isn't connected on this computer")?
        };
        let addr = SocketAddr::new(ip, DEFAULT_PORT);
        let session = HostSession::bind(addr, platform_clock()).map_err(|e| {
            format!("Couldn't listen on {addr} ({e}). Is another copy of Deskbridge (or macbridge) sharing already?")
        })?;
        session.set_name(&tailscale::this_device_name());
        let inner = platform_handler(&session)?;
        let gate = Arc::new(Gate {
            trusted: Mutex::new(settings.trusted.clone()),
            own_user: Mutex::new((settings.trust_own_devices && !me.is_empty()).then(|| me.to_string())),
            pending: Mutex::new(None),
            answers: Mutex::new(HashMap::new()),
            who: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            notify,
            allow_local: local,
            headless,
        });
        session.spawn(Arc::new(Gated { gate: gate.clone(), inner }));
        eprintln!("sharing on {addr}");
        Ok(Service { session, gate, ip })
    }

    pub fn state(&self) -> State {
        match self.session.viewer() {
            Some(v) => {
                let who = self.gate.who.lock().unwrap().get(&v.addr.ip()).map(|(w, _)| w.clone());
                State::Viewing {
                    name: who.as_ref().map(|w| w.name.clone()).filter(|n| !n.is_empty()).unwrap_or(v.name),
                    user: who.map(|w| w.user).unwrap_or_default(),
                }
            }
            None => State::Listening(self.ip),
        }
    }

    /// The question waiting for an answer, if any.
    pub fn pending(&self) -> Option<Request> {
        self.gate.pending.lock().unwrap().clone()
    }

    /// Answers question `id`. "Always" adds the device to `settings`' trusted ones.
    pub fn decide(&self, id: u64, decision: Decision, settings: &mut Settings) {
        let Some(req) = self.gate.pending.lock().unwrap().take_if(|r| r.id == id) else { return };
        let answer = match decision {
            Decision::Deny => Approval::Deny("The other computer said no".into()),
            Decision::AllowOnce => Approval::Allow,
            Decision::AlwaysAllow => {
                let t = Trusted { node_id: req.who.node_id.clone(), name: req.who.name.clone(), user: req.who.user.clone() };
                if !settings.trusted.iter().any(|x| x.node_id == t.node_id) {
                    settings.trusted.push(t);
                }
                *self.gate.trusted.lock().unwrap() = settings.trusted.clone();
                Approval::Allow
            }
        };
        self.gate.answers.lock().unwrap().insert(req.addr, (answer, Instant::now()));
        (self.gate.notify)();
    }

    /// The trusted devices changed (one was removed in the app).
    pub fn set_trusted(&self, trusted: &[Trusted]) {
        *self.gate.trusted.lock().unwrap() = trusted.to_vec();
    }

    /// Devices of Tailscale user `me` get in without asking (or not, with None).
    pub fn set_own_user(&self, me: Option<String>) {
        *self.gate.own_user.lock().unwrap() = me;
    }

    /// Ends the current session, and doesn't let that viewer straight back in.
    pub fn disconnect(&self) {
        if let Some(v) = self.session.viewer() {
            self.gate.answers.lock().unwrap().insert(v.addr, (Approval::Deny("Disconnected by the other computer".into()), Instant::now()));
            self.session.disconnect("Disconnected by the other computer");
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.session.disconnect("Sharing was turned off on the other computer");
    }
}

/// The clock capture times are stamped with on this OS.
fn platform_clock() -> fn() -> u64 {
    #[cfg(target_os = "macos")]
    {
        macos::clock
    }
    #[cfg(not(target_os = "macos"))]
    {
        now_us
    }
}

/// Microseconds on the host's clock (a `MonoClock`): pongs carry it, and capture times must
/// be stamped on it.
#[cfg(not(target_os = "macos"))]
pub(crate) fn now_us() -> u64 {
    static START: std::sync::OnceLock<proto::clock::MonoClock> = std::sync::OnceLock::new();
    START.get_or_init(proto::clock::MonoClock::new).now_us()
}

fn platform_handler(session: &HostSession) -> Result<Arc<dyn HostHandler>, String> {
    #[cfg(target_os = "macos")]
    {
        macos::start(session.clone())
    }
    #[cfg(windows)]
    {
        windows::start(session.clone())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = session;
        Err("Sharing a Linux computer is coming in a later version; viewing works.".into())
    }
}
