//! The network thread: finds the other computer on the tailnet, runs the session, hands
//! frames to the presenter, and keeps the status the UI shows up to date. Plus a slow thread
//! that asks Tailscale how the other computer is reached.

use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use proto::client::{Client, ClientConfig, ClientEvent, ClientStats};
use proto::clock::MonoClock;
use proto::{Arrangement, Codec, DEFAULT_PORT, Mode, Os};

use super::state::{Job, NEED_KEYFRAME, Path, Phase, Shared};
use crate::tailscale;

pub enum Command {
    SetMode(Mode),
    /// How the picture's display sits beside the other computer's own screen (a Mac's).
    SetArrangement(Arrangement),
    SetBitrate(u32),
    SetCodec(Codec),
    /// Connect to another computer (a Tailscale name, or IP[:port]).
    SetHost(String),
    /// Sound here, and the other computer's speakers muted meanwhile.
    SetAudio { enabled: bool, mute_mac: bool },
    /// Text copied here, for the other computer's clipboard.
    Clipboard(String),
}

#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub codec: Codec,
    pub bitrate_kbps: u32,
    pub fec_percent: u8,
    pub mode: Option<Mode>,
    pub arrangement: Arrangement,
    pub audio: bool,
    pub mute_mac: bool,
    /// This computer's name, for the other's "allow?" question.
    pub name: String,
}

pub fn spawn(shared: Arc<Shared>, target: Target, jobs: Sender<Job>) -> Sender<Command> {
    let (tx, rx) = std::sync::mpsc::channel();
    let s = shared.clone();
    std::thread::Builder::new()
        .name("network".into())
        .spawn(move || {
            crate::platform::raise_thread_priority("Games");
            run(&s, target, &jobs, &rx)
        })
        .expect("spawn network");
    std::thread::Builder::new().name("tailscale".into()).spawn(move || watch_tailscale(&shared)).expect("spawn tailscale");
    tx
}

/// Resolves "macbook-air", "macbook-air:47900", "100.1.2.3" or "[fd7a::1]:47900".
fn resolve(host: &str) -> Option<SocketAddr> {
    if let Ok(a) = host.parse::<SocketAddr>() {
        return Some(a);
    }
    let (name, port) = match host.rsplit_once(':') {
        Some((n, p)) if !n.contains(':') => (n, p.parse().ok()?),
        _ => (host, DEFAULT_PORT),
    };
    let addrs: Vec<SocketAddr> = (name, port).to_socket_addrs().ok()?.collect();
    // Tailscale's IPv4 address first: shortest headers, most widely routed.
    addrs.iter().find(|a| a.is_ipv4()).or(addrs.first()).copied()
}

fn run(shared: &Shared, mut target: Target, jobs: &Sender<Job>, commands: &Receiver<Command>) {
    let clock = *shared.clock.get_or_init(MonoClock::new);
    loop {
        if target.host.trim().is_empty() {
            shared.update(|s| s.phase = Phase::Failed("No computer chosen".into()));
            wait_for_commands(commands, &mut target, Duration::from_secs(3600));
            continue;
        }
        let Some(addr) = resolve(&target.host) else {
            let why = format!("Can't find \"{}\". Is Tailscale on, on both computers?", target.host);
            shared.update(|s| {
                s.host = target.host.clone();
                s.phase = Phase::Failed(why);
            });
            wait_for_commands(commands, &mut target, Duration::from_secs(2));
            continue;
        };
        shared.update(|s| {
            s.phase = Phase::Connecting;
            s.host = target.host.clone();
            s.codec = target.codec;
            s.bitrate_kbps = target.bitrate_kbps;
        });
        *shared.host_ip.lock().unwrap() = Some(addr.ip());
        let cfg = ClientConfig {
            host: addr,
            codec: target.codec,
            bitrate_kbps: target.bitrate_kbps,
            fec_percent: target.fec_percent,
            mode: target.mode,
            arrangement: target.arrangement,
            audio: target.audio,
            mute_mac: target.mute_mac,
            name: target.name.clone(),
            os: Os::this(),
        };
        let mut client = match Client::connect_with_clock(cfg, clock) {
            Ok(c) => c,
            Err(e) => {
                shared.update(|s| s.phase = Phase::Failed(format!("network: {e}")));
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        session(shared, &mut client, &mut target, jobs, commands);
        super::input::set_link(None);
        client.disconnect();
        let _ = jobs.send(Job::Stop);
    }
}

/// Sleeps up to `wait`, or until a command changes the target.
fn wait_for_commands(commands: &Receiver<Command>, target: &mut Target, wait: Duration) {
    if let Ok(c) = commands.recv_timeout(wait) {
        apply_offline(c, target);
    }
}

fn apply_offline(c: Command, target: &mut Target) {
    match c {
        Command::SetMode(m) => target.mode = Some(m),
        Command::SetArrangement(a) => target.arrangement = a,
        Command::SetBitrate(k) => target.bitrate_kbps = k,
        Command::SetCodec(c) => target.codec = c,
        Command::SetHost(h) => target.host = h,
        Command::SetAudio { enabled, mute_mac } => {
            target.audio = enabled;
            target.mute_mac = mute_mac;
        }
        // Not connected: only what's copied while connected goes across.
        Command::Clipboard(_) => {}
    }
}

/// One connection, until the target changes in a way that needs a new one.
fn session(shared: &Shared, client: &mut Client, target: &mut Target, jobs: &Sender<Job>, commands: &Receiver<Command>) {
    let mut events = Vec::new();
    let mut last_stats = Instant::now();
    let mut seen = ClientStats::default();
    loop {
        client.poll(&mut |e| events.push(e));
        for e in events.drain(..) {
            match e {
                ClientEvent::Started { codec, mode, bitrate_kbps, host, host_os } => {
                    let _ = jobs.send(Job::Start { codec, size: (mode.width as u32, mode.height as u32) });
                    super::input::set_remote_os(host_os);
                    super::input::set_link(Some(client.input()));
                    crate::platform::set_aspect(mode.width, mode.height);
                    target.mode = Some(mode);
                    shared.update(|s| {
                        s.phase = Phase::Streaming;
                        s.codec = codec;
                        s.mode = Some(mode);
                        s.bitrate_kbps = bitrate_kbps;
                        s.host_name = host;
                        s.host_os = host_os;
                    });
                }
                ClientEvent::Waiting => shared.update(|s| {
                    if s.phase != Phase::Waiting {
                        s.phase = Phase::Waiting;
                    }
                }),
                ClientEvent::Modes { current, modes } => shared.update(|s| {
                    s.mode = Some(current);
                    s.modes = modes;
                }),
                ClientEvent::Frame(f) => {
                    let c = &shared.counters;
                    c.frames_in.fetch_add(1, Ordering::Relaxed);
                    if let Some(l) = shared.latency_us(f.capture_us).filter(|l| *l < 5_000_000) {
                        c.arrive_us.fetch_add(l, Ordering::Relaxed);
                        c.arrive_n.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = jobs.send(Job::Frame(f));
                }
                ClientEvent::Cursor(img) => crate::platform::set_remote_cursor(img),
                ClientEvent::Clipboard(text) => crate::platform::clipboard::set_text(text),
                ClientEvent::Audio(pcm) => {
                    if target.audio {
                        shared.jitter.lock().unwrap().push(&pcm);
                    }
                }
                ClientEvent::Ended(why) => {
                    super::input::set_link(None);
                    let _ = jobs.send(Job::Stop);
                    shared.update(|s| s.phase = Phase::Ended(why));
                }
            }
        }
        loop {
            match commands.try_recv() {
                Ok(Command::SetMode(m)) => {
                    target.mode = Some(m);
                    client.set_mode(m);
                }
                Ok(Command::SetArrangement(a)) => {
                    target.arrangement = a;
                    client.set_arrangement(a);
                }
                Ok(Command::Clipboard(text)) => client.send_clipboard(&text),
                Ok(Command::SetBitrate(k)) => {
                    target.bitrate_kbps = k;
                    client.set_bitrate(k);
                    shared.update(|s| s.bitrate_kbps = k);
                }
                Ok(Command::SetAudio { enabled, mute_mac }) => {
                    target.audio = enabled;
                    target.mute_mac = mute_mac;
                    client.set_audio(enabled, mute_mac);
                }
                // These need a new session.
                Ok(c @ (Command::SetCodec(_) | Command::SetHost(_))) => {
                    apply_offline(c, target);
                    return;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if NEED_KEYFRAME.swap(false, Ordering::Relaxed) {
            client.request_keyframe();
        }
        if last_stats.elapsed() >= Duration::from_millis(250) {
            last_stats = Instant::now();
            let now = client.stats();
            let c = &shared.counters;
            c.bytes.fetch_add(now.bytes.saturating_sub(seen.bytes), Ordering::Relaxed);
            c.lost.fetch_add(now.reassembly.lost.saturating_sub(seen.reassembly.lost), Ordering::Relaxed);
            c.recovered
                .fetch_add(now.reassembly.recovered.saturating_sub(seen.reassembly.recovered), Ordering::Relaxed);
            c.keyframe_requests
                .fetch_add(now.keyframe_requests.saturating_sub(seen.keyframe_requests), Ordering::Relaxed);
            c.dropped.fetch_add(now.dropped.saturating_sub(seen.dropped), Ordering::Relaxed);
            seen = now;
            if let Some(o) = client.clock_offset_us() {
                shared.offset_us.store(o, Ordering::Relaxed);
            }
            let rtt = now.rtt_us.map(|r| r as f32 / 1000.0);
            shared.status.lock().unwrap().rtt_ms = rtt;
        }
    }
}

/// Every few seconds: the tailnet's devices, and how the Mac is reached.
fn watch_tailscale(shared: &Shared) {
    loop {
        if let Ok(peers) = tailscale::peers() {
            let ip = *shared.host_ip.lock().unwrap();
            let path = ip.map(|ip| tailscale::path_to(ip, &peers)).unwrap_or(Path::Unknown);
            let changed = {
                let mut s = shared.status.lock().unwrap();
                let changed = s.path != path;
                s.path = path;
                changed
            };
            *shared.peers.lock().unwrap() = peers;
            if changed {
                shared.wake();
            }
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}
