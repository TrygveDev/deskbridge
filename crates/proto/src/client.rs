//! The client's side of a session: says hello until the host answers, keeps the session alive,
//! measures the clock, puts frames back together, and only lets through frames the decoder can
//! use (after a loss, nothing until the next keyframe, which it asks for).

use std::collections::VecDeque;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::AudioReceiver;
use crate::clipboard::ClipboardSync;
use crate::clock::{ClockSync, MonoClock};
use crate::video::{Frame, ReassemblyStats, Reassembler};
use crate::wire::{
    Arrangement, Codec, Os, Control, InputEvent, KIND_AUDIO, KIND_CONTROL, KIND_VIDEO, MAX_DATAGRAM, MAX_INPUT_EVENTS, Mode,
    PROTOCOL_VERSION,
};

const HELLO_EVERY: Duration = Duration::from_millis(500);
const HEARTBEAT_EVERY: Duration = Duration::from_millis(500);
const PING_EVERY: Duration = Duration::from_millis(250);
/// Asking again for a keyframe that hasn't come (the request or the keyframe was lost).
const KEYFRAME_RETRY: Duration = Duration::from_millis(250);
/// A frame still incomplete after this is lost. At 60 fps that's six frames' time; Wi-Fi
/// stragglers come within a few ms, so this is only for the frame before a still screen.
const FRAME_DEADLINE: Duration = Duration::from_millis(100);
/// The host is gone after this much silence.
const HOST_TIMEOUT: Duration = Duration::from_secs(3);
/// Most datagrams handled per `poll`, so the timers still run under a flood.
const BATCH: usize = 1024;
/// Input events not yet acknowledged go again this often.
const INPUT_RESEND: Duration = Duration::from_millis(20);
/// Most input events kept for resending (the host's been away a while if there are more).
const INPUT_OUTBOX: usize = 512;
/// A pointer image still missing pieces after this is asked for again.
const CURSOR_RETRY: Duration = Duration::from_millis(120);
/// The largest pointer image accepted (bytes, unpacked).
const CURSOR_MAX: usize = 256 * 256 * 4;

#[derive(Clone, Debug)]
pub struct ClientConfig {
    pub host: SocketAddr,
    pub codec: Codec,
    pub bitrate_kbps: u32,
    pub fec_percent: u8,
    pub mode: Option<Mode>,
    /// How the PC's display sits beside the Mac's screen.
    pub arrangement: Arrangement,
    /// Sound wanted, and the Mac's own speakers quiet meanwhile.
    pub audio: bool,
    pub mute_mac: bool,
    /// This device's name and OS, for the host's "allow?" question.
    pub name: String,
    pub os: Os,
}

#[derive(Debug)]
pub enum ClientEvent {
    /// The stream started; `host` and `host_os` are the other computer's name and OS.
    Started { codec: Codec, mode: Mode, bitrate_kbps: u32, host: String, host_os: Os },
    /// Someone at the other computer is being asked to let us in.
    Waiting,
    Modes { current: Mode, modes: Vec<Mode> },
    Frame(Frame),
    /// The Mac's pointer image.
    Cursor(CursorImage),
    /// Sound: interleaved 48 kHz stereo, in order.
    Audio(Vec<i16>),
    /// Text copied on the Mac, for this side's clipboard.
    Clipboard(String),
    /// The host ended the session or stopped answering. The client keeps saying hello, so it
    /// reconnects by itself when the host is back.
    Ended(String),
}

/// The Mac's pointer: `rgba` is width x height, straight alpha, in stream pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorImage {
    pub serial: u32,
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub rgba: Vec<u8>,
}

struct CursorParts {
    serial: u32,
    width: u16,
    height: u16,
    hot: (u16, u16),
    chunks: Vec<Option<Vec<u8>>>,
    since: Instant,
}

/// Sends keyboard and mouse to the host, from any thread, at once (not on the next `poll`).
/// Keys, buttons and wheel are numbered and sent again until acknowledged; pointer moves are
/// sent once (the next one supersedes a lost one).
#[derive(Clone)]
pub struct InputLink {
    inner: Arc<InputShared>,
}

struct InputShared {
    socket: UdpSocket,
    host: SocketAddr,
    state: Mutex<InputState>,
}

struct InputState {
    epoch: u32,
    next_seq: u32,
    outbox: VecDeque<(u32, InputEvent)>,
    /// Only while streaming: input typed before (or between) sessions is dropped, not saved.
    live: bool,
    last_sent: Instant,
}

impl InputLink {
    fn new(socket: UdpSocket, host: SocketAddr) -> InputLink {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
            .unwrap_or(1)
            | 1;
        InputLink {
            inner: Arc::new(InputShared {
                socket,
                host,
                state: Mutex::new(InputState {
                    epoch,
                    next_seq: 1,
                    outbox: VecDeque::new(),
                    live: false,
                    last_sent: Instant::now(),
                }),
            }),
        }
    }

    /// Whether input goes anywhere now (a stream is running).
    pub fn live(&self) -> bool {
        self.inner.state.lock().unwrap().live
    }

    pub fn send(&self, event: InputEvent) {
        let mut st = self.inner.state.lock().unwrap();
        if !st.live {
            return;
        }
        let seq = st.next_seq;
        st.next_seq = st.next_seq.wrapping_add(1);
        st.outbox.push_back((seq, event));
        if st.outbox.len() > INPUT_OUTBOX {
            st.outbox.pop_front();
        }
        self.flush(&mut st);
    }

    pub fn mouse_move(&self, x: u16, y: u16) {
        if self.live() {
            let _ = self.inner.socket.send_to(&Control::MouseMove { x, y }.encode(), self.inner.host);
        }
    }

    fn flush(&self, st: &mut InputState) {
        let Some(&(first_seq, _)) = st.outbox.front() else { return };
        let events = st.outbox.iter().take(MAX_INPUT_EVENTS).map(|&(_, e)| e).collect();
        let msg = Control::Input { epoch: st.epoch, first_seq, events };
        let _ = self.inner.socket.send_to(&msg.encode(), self.inner.host);
        st.last_sent = Instant::now();
    }

    fn set_live(&self, live: bool) {
        let mut st = self.inner.state.lock().unwrap();
        st.live = live;
        if !live {
            st.outbox.clear();
        }
    }

    fn acked(&self, epoch: u32, seq: u32) {
        let mut st = self.inner.state.lock().unwrap();
        if epoch != st.epoch {
            return;
        }
        while st.outbox.front().is_some_and(|&(s, _)| (seq.wrapping_sub(s) as i32) >= 0) {
            st.outbox.pop_front();
        }
    }

    fn resend_due(&self, now: Instant) {
        let mut st = self.inner.state.lock().unwrap();
        if !st.outbox.is_empty() && now.duration_since(st.last_sent) >= INPUT_RESEND {
            self.flush(&mut st);
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ClientStats {
    pub rtt_us: Option<u64>,
    pub min_rtt_us: Option<u64>,
    pub bytes: u64,
    pub keyframe_requests: u64,
    /// Frames thrown away while waiting for a keyframe.
    pub dropped: u64,
    pub reassembly: ReassemblyStats,
    pub audio_chunks: u64,
    pub audio_lost: u64,
}

pub struct Client {
    socket: UdpSocket,
    cfg: ClientConfig,
    clock: MonoClock,
    sync: ClockSync,
    reasm: Reassembler,
    started: bool,
    /// The stream's generation, from its StreamStart.
    generation: Option<u8>,
    waiting_key: bool,
    last_rx: Instant,
    last_hello: Option<Instant>,
    last_heartbeat: Option<Instant>,
    last_ping: Option<Instant>,
    last_key_request: Option<Instant>,
    stats: ClientStats,
    buf: Vec<u8>,
    input: InputLink,
    cursor: Option<CursorParts>,
    cursor_done: Option<u32>,
    last_cursor_request: Option<Instant>,
    audio: AudioReceiver,
    clipboard: ClipboardSync,
}

impl Client {
    pub fn connect(cfg: ClientConfig) -> io::Result<Client> {
        Self::connect_with_clock(cfg, MonoClock::new())
    }

    /// With a clock that outlives this client (so latency numbers carry across reconnects).
    pub fn connect_with_clock(cfg: ClientConfig, clock: MonoClock) -> io::Result<Client> {
        let any: SocketAddr = if cfg.host.is_ipv6() { "[::]:0".parse().unwrap() } else { "0.0.0.0:0".parse().unwrap() };
        let socket = crate::net::udp_socket(any)?;
        socket.set_read_timeout(Some(Duration::from_millis(4)))?;
        let input = InputLink::new(socket.try_clone()?, cfg.host);
        Ok(Client {
            socket,
            cfg,
            clock,
            sync: ClockSync::default(),
            reasm: Reassembler::new(),
            started: false,
            generation: None,
            waiting_key: true,
            last_rx: Instant::now(),
            last_hello: None,
            last_heartbeat: None,
            last_ping: None,
            last_key_request: None,
            stats: ClientStats::default(),
            buf: vec![0; MAX_DATAGRAM + 64],
            input,
            cursor: None,
            cursor_done: None,
            last_cursor_request: None,
            audio: AudioReceiver::default(),
            clipboard: ClipboardSync::new(),
        })
    }

    pub fn config(&self) -> &ClientConfig {
        &self.cfg
    }

    pub fn clock(&self) -> MonoClock {
        self.clock
    }

    /// The host's clock minus ours, once measured.
    pub fn clock_offset_us(&self) -> Option<i64> {
        self.sync.offset_us()
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn stats(&self) -> ClientStats {
        ClientStats {
            rtt_us: self.sync.rtt_us(),
            min_rtt_us: self.sync.min_rtt_us(),
            reassembly: self.reasm.stats,
            audio_chunks: self.audio.chunks,
            audio_lost: self.audio.lost,
            ..self.stats
        }
    }

    fn send(&self, msg: &Control) {
        let _ = self.socket.send_to(&msg.encode(), self.cfg.host);
    }

    fn hello(&self) -> Control {
        Control::Hello {
            version: PROTOCOL_VERSION,
            codec: self.cfg.codec,
            bitrate_kbps: self.cfg.bitrate_kbps,
            fec_percent: self.cfg.fec_percent,
            mode: self.cfg.mode,
            arrangement: self.cfg.arrangement,
            name: self.cfg.name.clone(),
            os: self.cfg.os,
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.cfg.mode = Some(mode);
        if self.started {
            self.send(&Control::SetMode(mode));
        }
    }

    pub fn set_arrangement(&mut self, arrangement: Arrangement) {
        self.cfg.arrangement = arrangement;
        if self.started {
            self.send(&Control::SetArrangement(arrangement));
        }
    }

    /// The handle that sends keyboard and mouse for this session.
    pub fn input(&self) -> InputLink {
        self.input.clone()
    }

    pub fn set_audio(&mut self, enabled: bool, mute_mac: bool) {
        self.cfg.audio = enabled;
        self.cfg.mute_mac = mute_mac;
        if self.started {
            self.send(&Control::Audio { enabled, mute_mac });
        }
    }

    /// Text copied on this side: to the Mac's clipboard, while streaming.
    pub fn send_clipboard(&mut self, text: &str) {
        if !self.started {
            return;
        }
        for m in self.clipboard.send(text, Instant::now()) {
            self.send(&m);
        }
    }

    pub fn set_bitrate(&mut self, kbps: u32) {
        self.cfg.bitrate_kbps = kbps;
        if self.started {
            self.send(&Control::SetBitrate(kbps));
        }
    }

    pub fn request_keyframe(&mut self) {
        self.waiting_key = true;
        self.ask_keyframe(Instant::now());
    }

    fn ask_keyframe(&mut self, now: Instant) {
        if self.last_key_request.is_some_and(|t| now.duration_since(t) < KEYFRAME_RETRY) {
            return;
        }
        self.last_key_request = Some(now);
        self.stats.keyframe_requests += 1;
        self.send(&Control::KeyframeRequest);
    }

    pub fn disconnect(&mut self) {
        self.input.send(InputEvent::ReleaseAll);
        self.send(&Control::Bye(String::new()));
        self.set_started(false);
    }

    fn set_started(&mut self, started: bool) {
        self.started = started;
        self.input.set_live(started);
        if !started {
            self.clipboard.reset();
        }
    }

    fn due(last: Option<Instant>, every: Duration, now: Instant) -> bool {
        last.is_none_or(|t| now.duration_since(t) >= every)
    }

    /// Waits a few ms for datagrams, handles what came, and runs the timers.
    pub fn poll(&mut self, emit: &mut impl FnMut(ClientEvent)) {
        for i in 0..BATCH {
            if i == 1 {
                // Got one: take the rest without waiting.
                let _ = self.socket.set_nonblocking(true);
            }
            let n = match self.socket.recv_from(&mut self.buf) {
                Ok((n, from)) if from == self.cfg.host || from.ip() == self.cfg.host.ip() => n,
                Ok(_) => continue,
                Err(_) => break,
            };
            self.last_rx = Instant::now();
            self.stats.bytes += n as u64;
            match self.buf[0] {
                KIND_VIDEO => {
                    let now = Instant::now();
                    if let Some(f) = self.reasm.push(&self.buf[..n], now) {
                        self.frame(f, now, emit);
                    }
                }
                KIND_AUDIO => {
                    let buf = &self.buf[..n];
                    self.audio.push(buf, |s| emit(ClientEvent::Audio(s.to_vec())));
                }
                KIND_CONTROL => {
                    if let Some(msg) = Control::decode(&self.buf[..n]) {
                        self.control(msg, emit);
                    }
                }
                _ => {}
            }
        }
        let _ = self.socket.set_nonblocking(false);
        self.timers(Instant::now(), emit);
    }

    fn frame(&mut self, f: Frame, now: Instant, emit: &mut impl FnMut(ClientEvent)) {
        if f.keyframe {
            self.waiting_key = false;
        } else if f.skipped > 0 {
            self.waiting_key = true;
        }
        if self.waiting_key {
            self.stats.dropped += 1;
            self.ask_keyframe(now);
            return;
        }
        emit(ClientEvent::Frame(f));
    }

    fn control(&mut self, msg: Control, emit: &mut impl FnMut(ClientEvent)) {
        match msg {
            Control::Pong { client_us, host_us } => self.sync.update(client_us, host_us, self.clock.now_us()),
            Control::Waiting if !self.started => emit(ClientEvent::Waiting),
            Control::StreamStart { generation, codec, mode, bitrate_kbps, name, os } => {
                // A new stream (or our hello answered again): its first frame is a keyframe.
                // After a gap, or from a restarted host, the generation can be the one we had,
                // with frame ids from 0 again: start the reassembly over, or they all look late.
                if !self.started || self.generation != Some(generation) {
                    self.reasm.reset();
                }
                self.generation = Some(generation);
                if !self.started {
                    self.send(&Control::Audio { enabled: self.cfg.audio, mute_mac: self.cfg.mute_mac });
                }
                self.set_started(true);
                self.waiting_key = true;
                self.last_key_request = None;
                emit(ClientEvent::Started { codec, mode, bitrate_kbps, host: name, host_os: os });
            }
            Control::Modes { current, modes } => emit(ClientEvent::Modes { current, modes }),
            Control::InputAck { epoch, seq } => self.input.acked(epoch, seq),
            Control::Clipboard { serial, index, count, data } => {
                let (ack, text) = self.clipboard.receive(serial, index, count, data);
                if let Some(ack) = ack {
                    self.send(&ack);
                }
                if let Some(text) = text {
                    emit(ClientEvent::Clipboard(text));
                }
            }
            Control::ClipboardAck { serial } => self.clipboard.acked(serial),
            Control::Cursor { serial, index, count, width, height, hot_x, hot_y, data } => {
                self.cursor_part(serial, index, count, (width, height), (hot_x, hot_y), data, emit);
            }
            Control::Bye(why) => {
                self.set_started(false);
                emit(ClientEvent::Ended(if why.is_empty() { "The other computer ended the session".into() } else { why }));
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn cursor_part(
        &mut self,
        serial: u32,
        index: u8,
        count: u8,
        (width, height): (u16, u16),
        hot: (u16, u16),
        data: Vec<u8>,
        emit: &mut impl FnMut(ClientEvent),
    ) {
        if count == 0 || index >= count || self.cursor_done == Some(serial) {
            return;
        }
        let newer = |than: u32| (serial.wrapping_sub(than) as i32) > 0;
        let fresh = match &self.cursor {
            Some(p) => p.serial != serial && newer(p.serial),
            None => self.cursor_done.is_none_or(newer),
        };
        if fresh {
            self.cursor = Some(CursorParts {
                serial,
                width,
                height,
                hot,
                chunks: vec![None; count as usize],
                since: Instant::now(),
            });
        }
        let Some(parts) = self.cursor.as_mut().filter(|p| p.serial == serial && p.chunks.len() == count as usize)
        else {
            return;
        };
        parts.chunks[index as usize] = Some(data);
        if parts.chunks.iter().any(Option::is_none) {
            return;
        }
        let parts = self.cursor.take().expect("checked above");
        self.cursor_done = Some(serial);
        let packed: Vec<u8> = parts.chunks.into_iter().flatten().flatten().collect();
        let want = parts.width as usize * parts.height as usize * 4;
        if want > CURSOR_MAX {
            return;
        }
        match miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, CURSOR_MAX) {
            Ok(rgba) if rgba.len() == want => emit(ClientEvent::Cursor(CursorImage {
                serial,
                width: parts.width,
                height: parts.height,
                hot_x: parts.hot.0,
                hot_y: parts.hot.1,
                rgba,
            })),
            _ => {}
        }
    }

    fn timers(&mut self, now: Instant, emit: &mut impl FnMut(ClientEvent)) {
        self.input.resend_due(now);
        for m in self.clipboard.resend(now) {
            self.send(&m);
        }
        if self.started
            && self.cursor.as_ref().is_some_and(|p| now.duration_since(p.since) >= CURSOR_RETRY)
            && Self::due(self.last_cursor_request, CURSOR_RETRY, now)
        {
            self.last_cursor_request = Some(now);
            self.send(&Control::CursorRequest);
        }
        if self.started && now.duration_since(self.last_rx) > HOST_TIMEOUT {
            self.set_started(false);
            emit(ClientEvent::Ended("The Mac stopped answering".into()));
        }
        if !self.started && Self::due(self.last_hello, HELLO_EVERY, now) {
            self.last_hello = Some(now);
            self.send(&self.hello());
        }
        if self.started && Self::due(self.last_heartbeat, HEARTBEAT_EVERY, now) {
            self.last_heartbeat = Some(now);
            self.send(&Control::Heartbeat);
            self.send(&Control::Audio { enabled: self.cfg.audio, mute_mac: self.cfg.mute_mac });
        }
        if Self::due(self.last_ping, PING_EVERY, now) {
            self.last_ping = Some(now);
            self.send(&Control::Ping { client_us: self.clock.now_us() });
        }
        if self.reasm.expire(now, FRAME_DEADLINE) > 0 {
            self.waiting_key = true;
        }
        if self.started && self.waiting_key {
            self.ask_keyframe(now);
        }
    }
}
