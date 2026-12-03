//! The host's side of a session: one UDP socket, one client at a time. It answers the client's
//! control messages (pings at once, on its own thread) and sends the frames it's given.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::AudioPacketizer;
use crate::clipboard::ClipboardSync;
use crate::video::Packetizer;
use crate::wire::{Arrangement, Os, CURSOR_CHUNK, Codec, Control, InputEvent, MAX_DATAGRAM, Mode, PROTOCOL_VERSION};

/// Video is paced: a frame sent in one burst overflows a queue on the way (the Mac's
/// network stack, Tailscale's tunnel, the Wi-Fi). Over Wi-Fi a keyframe's first 25–60
/// datagrams arrived and a third or more of the rest didn't, at 200 Mbps as unpaced: that
/// path took only about 60–85 Mbps in bursts. So the pace adapts: it starts here, drops by
/// `PACE_CUT` each time the client asks for a keyframe again (something was lost), and climbs
/// by `PACE_RAISE` each second nothing is, between `PACE_MIN_BPS` and `PACE_MAX_BPS`. It
/// remembers the pace that lost frames: it climbs back only to `PACE_BELOW` of that, then
/// creeps by `PACE_PROBE` a second (each overshoot costs a keyframe, a visible hitch), and
/// forgets it after `PACE_FORGET` without loss. `MACBRIDGE_PACE_MBPS` fixes it instead.
const PACE_START_BPS: f64 = 120e6;
const PACE_MIN_BPS: f64 = 20e6;
const PACE_MAX_BPS: f64 = 400e6;
const PACE_CUT: f64 = 0.7;
const PACE_RAISE: f64 = 1.1;
const PACE_BELOW: f64 = 0.85;
const PACE_PROBE: f64 = 1.01;
const PACE_FORGET: Duration = Duration::from_secs(30);
/// Datagrams that may go back to back before pacing starts (small frames go at once).
const PACE_BURST: usize = 8;
/// How long one datagram may wait for room in a full send queue before it's given up.
const SEND_RETRY: Duration = Duration::from_millis(10);

/// A client that's been silent this long is gone.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamRequest {
    pub codec: Codec,
    pub bitrate_kbps: u32,
    /// The mode wanted, or None for the host's default.
    pub mode: Option<Mode>,
    /// How the PC's display sits beside the Mac's screen.
    pub arrangement: Arrangement,
    /// Who's viewing (their device's name and OS).
    pub viewer: Peer,
}

/// A viewer, as its hello says: where from, its name and OS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub addr: SocketAddr,
    pub name: String,
    pub os: Os,
}

/// Whether a viewer may in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Approval {
    Allow,
    /// Not decided yet (someone is being asked): it's told to wait, and asks again.
    Wait,
    /// No, and why (the viewer shows it).
    Deny(String),
}

#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub codec: Codec,
    pub mode: Mode,
    /// What the mode menu offers.
    pub modes: Vec<Mode>,
}

/// What the host app does when the client asks for something. Called on the session's thread.
pub trait HostHandler: Send + Sync + 'static {
    /// A viewer that isn't connected says hello: let it in? Asked again with each hello (twice
    /// a second) while the answer is `Wait`. By default everyone on the network may.
    fn approve(&self, _viewer: &Peer) -> Approval {
        Approval::Allow
    }
    /// Start streaming as asked, or restart if already streaming (a new mode). Frames then go
    /// to `HostSession::send_frame`; the first must be a keyframe.
    fn start(&self, req: &StreamRequest) -> Result<StreamInfo, String>;
    fn stop(&self);
    /// Encode the next frame (or, if the screen is still, the last one again) as a keyframe.
    fn keyframe(&self);
    fn set_bitrate(&self, kbps: u32);
    /// A key, button or wheel event from the PC, in order, once each.
    fn input(&self, _event: &InputEvent) {}
    /// The PC's pointer moved; 0..=65535 across the picture.
    fn mouse_move(&self, _x: u16, _y: u16) {}
    /// Whether the PC wants sound, and the Mac's speakers quiet. (false, false) when the PC
    /// goes away.
    fn audio(&self, _enabled: bool, _mute_mac: bool) {}
    /// Text copied on the PC, for the Mac's clipboard.
    fn clipboard(&self, _text: String) {}
}

struct State {
    client: Option<SocketAddr>,
    last_seen: Instant,
    request: Option<StreamRequest>,
    fec_percent: u8,
    /// The stream being sent: its StreamStart (resent if the client asks again) and packetizer.
    started: Option<(Control, Control)>,
    packetizer: Packetizer,
    generation: u8,
    /// Testing: throw away this share of video datagrams (per mille), as bad Wi-Fi would.
    drop_per_mille: u32,
    rng: u64,
    /// Input events applied so far: the client's numbering (`epoch`) and the last one done.
    input_epoch: u32,
    input_applied: u32,
    /// The pointer image, ready to send.
    cursor: Vec<Control>,
    cursor_serial: u32,
    /// Sound: what the client asked for, and its packetizer.
    audio: (bool, bool),
    audio_packets: AudioPacketizer,
    /// Text copied on either side, on its way.
    clipboard: ClipboardSync,
    /// This host's name, for viewers' title bars.
    name: String,
    /// The viewer connected now, and whether the host's user asked to let it go.
    viewer: Option<Peer>,
    kick: bool,
}

struct Inner {
    socket: UdpSocket,
    clock: fn() -> u64,
    state: Mutex<State>,
    /// Paces video; held while a frame goes out (one frame at a time).
    pacer: Mutex<Pacer>,
    /// The pace; locked only for a moment (the control thread changes it).
    pace: Mutex<Pace>,
    bottleneck: Mutex<Option<Bottleneck>>,
}

/// A token bucket: `PACE_BURST` datagrams' worth of credit, refilled at the pace.
struct Pacer {
    credit: f64,
    at: Instant,
}

impl Pacer {
    fn new() -> Pacer {
        Pacer { credit: (PACE_BURST * MAX_DATAGRAM) as f64, at: Instant::now() }
    }

    /// Waits until `bytes` may go at `bps`.
    fn take(&mut self, bytes: usize, bps: f64) {
        let rate = bps / 8.0;
        let cap = (PACE_BURST * MAX_DATAGRAM) as f64;
        let now = Instant::now();
        self.credit = (self.credit + now.duration_since(self.at).as_secs_f64() * rate).min(cap);
        self.at = now;
        let short = bytes as f64 - self.credit;
        if short > 0.0 {
            wait_until(now + Duration::from_secs_f64(short / rate));
            let after = Instant::now();
            self.credit += after.duration_since(now).as_secs_f64() * rate;
            self.at = after;
        }
        self.credit -= bytes as f64;
    }
}

/// The pace, and how it adapts (see `PACE_START_BPS`).
struct Pace {
    bps: f64,
    /// Set by `MACBRIDGE_PACE_MBPS`: then it doesn't adapt.
    fixed: bool,
    stream_at: Instant,
    last_cut: Option<Instant>,
    last_raise: Instant,
    /// The pace at the last loss.
    ceiling: Option<f64>,
}

impl Pace {
    fn new() -> Pace {
        let fixed = std::env::var("MACBRIDGE_PACE_MBPS").ok().and_then(|v| v.parse::<f64>().ok()).filter(|&m| m > 0.0);
        let now = Instant::now();
        Pace {
            bps: fixed.map_or(PACE_START_BPS, |m| m * 1e6),
            fixed: fixed.is_some(),
            stream_at: now,
            last_cut: None,
            last_raise: now,
            ceiling: None,
        }
    }

    /// A new stream: its first keyframe request is just the start, not a loss.
    fn stream_started(&mut self, now: Instant) {
        self.stream_at = now;
    }

    /// The client asked for a keyframe: something was lost. Slower, at most every 200 ms
    /// (the client asks again every 250 ms while it waits, and each of those is news).
    fn lost(&mut self, now: Instant) {
        if self.fixed
            || now.saturating_duration_since(self.stream_at) < Duration::from_millis(300)
            || self.last_cut.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(200))
        {
            return;
        }
        self.ceiling = Some(self.bps);
        self.bps = (self.bps * PACE_CUT).max(PACE_MIN_BPS);
        self.last_cut = Some(now);
        eprintln!("frames lost: pacing video at {:.0} Mbps", self.bps / 1e6);
    }

    /// The pace now: a little faster for each second without loss.
    fn now(&mut self, now: Instant) -> f64 {
        let calm = self.last_cut.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1));
        if !self.fixed && calm && now.saturating_duration_since(self.last_raise) >= Duration::from_secs(1) {
            if self.last_cut.is_some_and(|t| now.saturating_duration_since(t) >= PACE_FORGET) {
                self.ceiling = None;
            }
            self.bps = match self.ceiling {
                Some(c) if self.bps < c * PACE_BELOW => (self.bps * PACE_RAISE).min(c * PACE_BELOW),
                Some(_) => self.bps * PACE_PROBE,
                None => self.bps * PACE_RAISE,
            }
            .min(PACE_MAX_BPS);
            self.last_raise = now;
        }
        self.bps
    }
}

/// Testing: a narrow link with a small queue on the way, as Wi-Fi can be. A datagram that
/// doesn't fit in the queue is dropped.
struct Bottleneck {
    bytes_per_sec: f64,
    queue: f64,
    held: f64,
    at: Instant,
}

impl Bottleneck {
    fn passes(&mut self, bytes: usize) -> bool {
        let now = Instant::now();
        self.held = (self.held - now.duration_since(self.at).as_secs_f64() * self.bytes_per_sec).max(0.0);
        self.at = now;
        if self.held + bytes as f64 > self.queue {
            return false;
        }
        self.held += bytes as f64;
        true
    }
}

/// Sleeps most of the way (the OS oversleeps a little), then spins the rest.
fn wait_until(until: Instant) {
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        if left > Duration::from_micros(1500) {
            std::thread::sleep(left - Duration::from_micros(1000));
        } else {
            std::thread::yield_now();
        }
    }
}

/// Sends a datagram; if the OS's queue is full (macOS says ENOBUFS rather than waiting),
/// waits for room a little rather than dropping it.
fn send_patiently(socket: &UdpSocket, d: &[u8], to: SocketAddr) {
    let start = Instant::now();
    loop {
        match socket.send_to(d, to) {
            Ok(_) => return,
            Err(e) if full(&e) && start.elapsed() < SEND_RETRY => std::thread::sleep(Duration::from_micros(100)),
            Err(_) => return,
        }
    }
}

#[cfg(test)]
#[test]
fn pacing_spreads_a_burst() {
    let mut p = Pacer::new();
    let start = Instant::now();
    for _ in 0..100 {
        p.take(MAX_DATAGRAM, 200e6);
    }
    // 92 datagrams past the burst, at 200 Mbps: 4.4 ms.
    let took = start.elapsed();
    assert!(took >= Duration::from_micros(4000), "{took:?}");
    // Generous: shared CI machines oversleep (a macOS runner once took 70 ms).
    assert!(took < Duration::from_millis(250), "{took:?}");
}

#[cfg(test)]
#[test]
fn pace_slows_on_loss_and_recovers() {
    let mut p = Pace {
        bps: 100e6,
        fixed: false,
        stream_at: Instant::now(),
        last_cut: None,
        last_raise: Instant::now(),
        ceiling: None,
    };
    let near = |a: f64, b: f64| (a - b).abs() < 1.0;
    let t0 = Instant::now() + Duration::from_secs(1);
    p.lost(t0);
    assert!(near(p.bps, 70e6));
    p.lost(t0 + Duration::from_millis(100)); // too soon after the last
    assert!(near(p.bps, 70e6));
    p.lost(t0 + Duration::from_millis(250)); // lost at 70: that's the ceiling now
    assert!(near(p.bps, 49e6));
    // Calm seconds: back up quickly to 85% of the ceiling (59.5), then only 1% a second.
    let mut t = t0 + Duration::from_millis(1300);
    assert!(near(p.now(t), 53.9e6));
    assert!(near(p.now(t + Duration::from_millis(500)), 53.9e6)); // not twice in a second
    t += Duration::from_secs(1);
    assert!(near(p.now(t), 53.9e6 * 1.1));
    t += Duration::from_secs(1);
    assert!(near(p.now(t), 59.5e6));
    t += Duration::from_secs(1);
    assert!(near(p.now(t), 59.5e6 * 1.01));
    // After 30 s without loss the ceiling is forgotten, and it climbs to the cap.
    for _ in 0..100 {
        t += Duration::from_secs(1);
        p.now(t);
    }
    assert!(near(p.bps, PACE_MAX_BPS));
    // The keyframe request that starts a stream isn't a loss.
    p.stream_started(t);
    p.lost(t + Duration::from_millis(10));
    assert!(near(p.bps, PACE_MAX_BPS));
}

fn full(e: &io::Error) -> bool {
    // ENOBUFS: 55 on macOS, 105 on Linux; WSAENOBUFS 10055 on Windows.
    e.kind() == io::ErrorKind::WouldBlock || matches!(e.raw_os_error(), Some(55 | 105 | 10055))
}

#[derive(Clone)]
pub struct HostSession {
    inner: Arc<Inner>,
}

impl HostSession {
    /// Binds the socket. `clock` is the host's microsecond clock, the one capture times use.
    pub fn bind(addr: SocketAddr, clock: fn() -> u64) -> io::Result<HostSession> {
        let socket = crate::net::udp_socket(addr)?;
        socket.set_read_timeout(Some(Duration::from_millis(250)))?;
        let state = State {
            client: None,
            last_seen: Instant::now(),
            request: None,
            fec_percent: 10,
            started: None,
            packetizer: Packetizer::new(Codec::Hevc, 0, 10),
            generation: 0,
            drop_per_mille: 0,
            rng: 0x9E37_79B9_7F4A_7C15,
            input_epoch: 0,
            input_applied: 0,
            cursor: Vec::new(),
            cursor_serial: 0,
            audio: (false, false),
            audio_packets: AudioPacketizer::new(),
            clipboard: ClipboardSync::new(),
            name: String::new(),
            viewer: None,
            kick: false,
        };
        let inner = Inner {
            socket,
            clock,
            state: Mutex::new(state),
            pacer: Mutex::new(Pacer::new()),
            pace: Mutex::new(Pace::new()),
            bottleneck: Mutex::new(None),
        };
        Ok(HostSession { inner: Arc::new(inner) })
    }

    /// Testing: drop `percent` % of video datagrams at random, to see FEC and recovery work.
    pub fn simulate_loss(&self, percent: f32) {
        self.inner.state.lock().unwrap().drop_per_mille = (percent * 10.0).clamp(0.0, 1000.0) as u32;
    }

    /// Testing: send video through a `mbps` link with a `queue_kb` queue, dropping what
    /// overflows it, as a weak Wi-Fi uplink does.
    pub fn simulate_bottleneck(&self, mbps: f64, queue_kb: f64) {
        *self.inner.bottleneck.lock().unwrap() = Some(Bottleneck {
            bytes_per_sec: mbps * 1e6 / 8.0,
            queue: queue_kb * 1024.0,
            held: 0.0,
            at: Instant::now(),
        });
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.socket.local_addr()
    }

    /// This host's name, as viewers show it.
    pub fn set_name(&self, name: &str) {
        self.inner.state.lock().unwrap().name = name.to_string();
    }

    /// The viewer connected now, if any.
    pub fn viewer(&self) -> Option<Peer> {
        self.inner.state.lock().unwrap().viewer.clone()
    }

    /// Ends the session with the connected viewer, telling it `why`. (It will say hello
    /// again: `approve` decides then.)
    pub fn disconnect(&self, why: &str) {
        let to = {
            let mut s = self.inner.state.lock().unwrap();
            s.kick = s.client.is_some();
            s.client
        };
        if let Some(to) = to {
            self.send_to(&Control::Bye(why.to_string()), to);
        }
    }

    pub fn streaming(&self) -> bool {
        self.inner.state.lock().unwrap().started.is_some()
    }

    /// Answers control messages on a thread of its own, forever.
    pub fn spawn(&self, handler: Arc<dyn HostHandler>) {
        let me = self.clone();
        std::thread::Builder::new().name("host-control".into()).spawn(move || me.run(handler)).expect("spawn");
    }

    fn send_to(&self, msg: &Control, to: SocketAddr) {
        let _ = self.inner.socket.send_to(&msg.encode(), to);
    }

    /// Sends an encoded (Annex B) frame to the client, if there is one. False if there isn't.
    pub fn send_frame(&self, frame: &[u8], keyframe: bool, capture_us: u64) -> bool {
        let mut pacer = self.inner.pacer.lock().unwrap();
        let mut datagrams = Vec::new();
        let to = {
            let mut s = self.inner.state.lock().unwrap();
            let (Some(to), Some(_)) = (s.client, s.started.as_ref()) else { return false };
            let State { packetizer, drop_per_mille, rng, .. } = &mut *s;
            packetizer.packetize(frame, keyframe, capture_us, |d| {
                if *drop_per_mille > 0 {
                    // xorshift64
                    *rng ^= *rng << 13;
                    *rng ^= *rng >> 7;
                    *rng ^= *rng << 17;
                    if (*rng % 1000) < *drop_per_mille as u64 {
                        return;
                    }
                }
                datagrams.push(d.to_vec());
            });
            to
        };
        // Out of the lock: pacing takes a few ms for a keyframe, and the control thread
        // shouldn't wait on it.
        let bps = self.inner.pace.lock().unwrap().now(Instant::now());
        let mut bottleneck = self.inner.bottleneck.lock().unwrap();
        for d in &datagrams {
            pacer.take(d.len(), bps);
            if bottleneck.as_mut().is_none_or(|b| b.passes(d.len())) {
                send_patiently(&self.inner.socket, d, to);
            }
        }
        true
    }

    /// Text copied on the Mac: to the PC's clipboard, if one is streaming.
    pub fn send_clipboard(&self, text: &str) {
        let (to, msgs) = {
            let mut s = self.inner.state.lock().unwrap();
            let (Some(to), Some(_)) = (s.client, s.started.as_ref()) else { return };
            (to, s.clipboard.send(text, Instant::now()))
        };
        for m in &msgs {
            self.send_to(m, to);
        }
    }

    /// Sends interleaved 48 kHz stereo, if the client wants sound. False if it doesn't.
    pub fn send_audio(&self, samples: &[i16], capture_us: u64) -> bool {
        let mut s = self.inner.state.lock().unwrap();
        let (Some(to), Some(_), (true, _)) = (s.client, s.started.as_ref(), s.audio) else { return false };
        let socket = &self.inner.socket;
        s.audio_packets.push(samples, capture_us, |d| {
            let _ = socket.send_to(d, to);
        });
        true
    }

    /// The Mac's pointer changed: `rgba` is width x height, straight alpha, in stream pixels.
    pub fn set_cursor(&self, rgba: &[u8], width: u16, height: u16, hot_x: u16, hot_y: u16) {
        let packed = miniz_oxide::deflate::compress_to_vec(rgba, 6);
        let mut s = self.inner.state.lock().unwrap();
        s.cursor_serial = s.cursor_serial.wrapping_add(1);
        let serial = s.cursor_serial;
        let chunks: Vec<&[u8]> = if packed.is_empty() { vec![&[]] } else { packed.chunks(CURSOR_CHUNK).collect() };
        if chunks.len() > u8::MAX as usize {
            return; // absurdly big; keep the last one
        }
        let count = chunks.len() as u8;
        s.cursor = chunks
            .iter()
            .enumerate()
            .map(|(i, c)| Control::Cursor {
                serial,
                index: i as u8,
                count,
                width,
                height,
                hot_x,
                hot_y,
                data: c.to_vec(),
            })
            .collect();
        if let (Some(to), Some(_)) = (s.client, s.started.as_ref()) {
            let msgs = s.cursor.clone();
            drop(s);
            for m in &msgs {
                self.send_to(m, to);
            }
        }
    }

    fn send_cursor(&self, to: SocketAddr) {
        let msgs = self.inner.state.lock().unwrap().cursor.clone();
        for m in &msgs {
            self.send_to(m, to);
        }
    }

    /// The client is gone: let go of its keys, and give the Mac its sound back.
    fn client_gone(&self, handler: &dyn HostHandler) {
        {
            let mut s = self.inner.state.lock().unwrap();
            s.client = None;
            s.started = None;
            s.viewer = None;
            s.kick = false;
            s.audio = (false, false);
            s.audio_packets.reset();
            s.clipboard.reset();
        }
        handler.input(&InputEvent::ReleaseAll);
        handler.audio(false, false);
        handler.stop();
    }

    fn run(&self, handler: Arc<dyn HostHandler>) {
        let mut buf = [0u8; MAX_DATAGRAM];
        // With nobody connected there's nothing to time out or resend: wake rarely.
        let mut idle = false;
        loop {
            let connected = self.inner.state.lock().unwrap().client.is_some();
            if idle == connected {
                idle = !connected;
                let every = if idle { Duration::from_secs(2) } else { Duration::from_millis(250) };
                let _ = self.inner.socket.set_read_timeout(Some(every));
            }
            let got = self.inner.socket.recv_from(&mut buf);
            let now = Instant::now();
            // A client gone quiet: stop streaming to it.
            let timed_out = {
                let s = self.inner.state.lock().unwrap();
                let gone = s.client.is_some() && now.duration_since(s.last_seen) > CLIENT_TIMEOUT;
                if gone {
                    eprintln!("client {:?} timed out", s.client);
                }
                gone || s.kick
            };
            if timed_out {
                self.client_gone(&*handler);
            }
            // Clipboard text not yet acknowledged goes again.
            let resend = {
                let mut s = self.inner.state.lock().unwrap();
                s.client.filter(|_| s.started.is_some()).map(|to| (to, s.clipboard.resend(now)))
            };
            if let Some((to, msgs)) = resend {
                for m in &msgs {
                    self.send_to(m, to);
                }
            }
            let Ok((n, from)) = got else { continue };
            let Some(msg) = Control::decode(&buf[..n]) else { continue };
            self.handle(msg, from, now, &*handler);
        }
    }

    fn handle(&self, msg: Control, from: SocketAddr, now: Instant, handler: &dyn HostHandler) {
        // Pings first and fast: their round trip is the clock measurement.
        if let Control::Ping { client_us } = msg {
            self.send_to(&Control::Pong { client_us, host_us: (self.inner.clock)() }, from);
        }
        let current = {
            let mut s = self.inner.state.lock().unwrap();
            if s.client == Some(from) {
                s.last_seen = now;
            }
            s.client
        };
        match msg {
            Control::Hello { version, codec, bitrate_kbps, fec_percent, mode, arrangement, name, os } => {
                if version != PROTOCOL_VERSION {
                    let why = if version < PROTOCOL_VERSION {
                        "This computer runs a newer Deskbridge: update the app you connect from".to_string()
                    } else {
                        "That computer runs an older Deskbridge: update it".to_string()
                    };
                    self.send_to(&Control::Bye(why), from);
                    return;
                }
                let viewer = Peer { addr: from, name, os };
                // A viewer that isn't the one connected now has to be let in.
                if current != Some(from) {
                    match handler.approve(&viewer) {
                        Approval::Allow => {}
                        Approval::Wait => {
                            self.send_to(&Control::Waiting, from);
                            return;
                        }
                        Approval::Deny(why) => {
                            self.send_to(&Control::Bye(why), from);
                            return;
                        }
                    }
                }
                let req = StreamRequest { codec, bitrate_kbps, mode, arrangement, viewer: viewer.clone() };
                {
                    let mut s = self.inner.state.lock().unwrap();
                    // The same client repeating itself (its hello crossed our answer): answer again.
                    if s.client == Some(from) && s.request.as_ref() == Some(&req)
                        && let Some((start, modes)) = s.started.clone() {
                            drop(s);
                            self.send_to(&start, from);
                            self.send_to(&modes, from);
                            return;
                        }
                    if current.is_some() && current != Some(from) {
                        eprintln!("new client {from} replaces {current:?}");
                    }
                    s.client = Some(from);
                    s.viewer = Some(viewer);
                    s.last_seen = now;
                    s.fec_percent = fec_percent.min(100);
                }
                self.start(req, from, handler);
            }
            // Not our client. If there's none (this host restarted, say), tell it, so it says
            // hello again: our pongs would otherwise keep it thinking the stream is alive.
            Control::Heartbeat if current.is_none() => {
                self.send_to(&Control::Bye("The other computer restarted".into()), from)
            }
            _ if current != Some(from) => {}
            Control::SetMode(mode) => {
                let req = {
                    let s = self.inner.state.lock().unwrap();
                    s.request.clone().map(|r| StreamRequest { mode: Some(mode), ..r })
                };
                if let Some(req) = req {
                    self.start(req, from, handler);
                }
            }
            Control::SetArrangement(arrangement) => {
                let req = {
                    let s = self.inner.state.lock().unwrap();
                    s.request.clone().filter(|r| r.arrangement != arrangement).map(|r| StreamRequest { arrangement, ..r })
                };
                if let Some(req) = req {
                    self.start(req, from, handler);
                }
            }
            Control::SetBitrate(kbps) => {
                if let Some(r) = self.inner.state.lock().unwrap().request.as_mut() {
                    r.bitrate_kbps = kbps;
                }
                handler.set_bitrate(kbps);
            }
            Control::KeyframeRequest => {
                self.inner.pace.lock().unwrap().lost(Instant::now());
                handler.keyframe();
            }
            Control::Bye(_) => self.client_gone(handler),
            Control::Input { epoch, first_seq, events } => {
                let mut due = Vec::new();
                let ack = {
                    let mut s = self.inner.state.lock().unwrap();
                    let behind = first_seq.wrapping_sub(s.input_applied.wrapping_add(1)) as i32;
                    // A new numbering, or events the client gave up on: carry on from these.
                    if s.input_epoch != epoch || behind > 0 {
                        s.input_epoch = epoch;
                        s.input_applied = first_seq.wrapping_sub(1);
                    }
                    for (i, e) in events.iter().enumerate() {
                        let seq = first_seq.wrapping_add(i as u32);
                        if seq == s.input_applied.wrapping_add(1) {
                            due.push(*e);
                            s.input_applied = seq;
                        }
                    }
                    s.input_applied
                };
                for e in &due {
                    handler.input(e);
                }
                self.send_to(&Control::InputAck { epoch, seq: ack }, from);
            }
            Control::MouseMove { x, y } => handler.mouse_move(x, y),
            Control::CursorRequest => self.send_cursor(from),
            Control::Clipboard { serial, index, count, data } => {
                let (ack, text) = self.inner.state.lock().unwrap().clipboard.receive(serial, index, count, data);
                if let Some(ack) = ack {
                    self.send_to(&ack, from);
                }
                if let Some(text) = text {
                    handler.clipboard(text);
                }
            }
            Control::ClipboardAck { serial } => self.inner.state.lock().unwrap().clipboard.acked(serial),
            Control::Audio { enabled, mute_mac } => {
                let changed = {
                    let mut s = self.inner.state.lock().unwrap();
                    let changed = s.audio != (enabled, mute_mac);
                    s.audio = (enabled, mute_mac);
                    if !enabled {
                        s.audio_packets.reset();
                    }
                    changed
                };
                if changed {
                    handler.audio(enabled, mute_mac);
                }
            }
            Control::Heartbeat | Control::Ping { .. } => {}
            // Host-to-client messages; a client doesn't send these.
            Control::StreamStart { .. }
            | Control::Waiting
            | Control::Modes { .. }
            | Control::Pong { .. }
            | Control::InputAck { .. }
            | Control::Cursor { .. } => {}
        }
    }

    fn start(&self, req: StreamRequest, to: SocketAddr, handler: &dyn HostHandler) {
        {
            // No frames while the stream is being (re)built: they'd belong to the old one.
            let mut s = self.inner.state.lock().unwrap();
            s.started = None;
        }
        let result = handler.start(&req);
        {
            // Building the stream can take a while (a new display, the capture starting), and
            // the client's messages wait meanwhile: that time isn't the client being silent.
            // Counted, it timed the client out, and its queued hellos restarted it over and over.
            let mut s = self.inner.state.lock().unwrap();
            if s.client == Some(to) {
                s.last_seen = Instant::now();
            }
        }
        match result {
            Ok(info) => {
                let mut s = self.inner.state.lock().unwrap();
                s.generation = s.generation.wrapping_add(1);
                self.inner.pace.lock().unwrap().stream_started(Instant::now());
                s.packetizer = Packetizer::new(info.codec, s.generation, s.fec_percent);
                let start = Control::StreamStart {
                    generation: s.generation,
                    codec: info.codec,
                    mode: info.mode,
                    bitrate_kbps: req.bitrate_kbps,
                    name: s.name.clone(),
                    os: Os::this(),
                };
                let modes = Control::Modes { current: info.mode, modes: info.modes };
                s.started = Some((start.clone(), modes.clone()));
                s.request = Some(req);
                drop(s);
                eprintln!("streaming {} {} to {to}", info.codec.name(), info.mode.label());
                self.send_to(&start, to);
                self.send_to(&modes, to);
                self.send_cursor(to);
            }
            Err(why) => {
                eprintln!("couldn't start the stream: {why}");
                self.send_to(&Control::Bye(why), to);
                let mut s = self.inner.state.lock().unwrap();
                s.client = None;
                s.viewer = None;
            }
        }
    }
}
