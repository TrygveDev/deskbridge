//! What the network thread, the presenter and the UI share.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use futures::channel::mpsc::UnboundedSender;
use proto::audio::Jitter;
use proto::clock::MonoClock;
use proto::video::Frame;
use proto::{Codec, Mode, Os};

/// What the network thread hands the presenter.
pub enum Job {
    /// A new stream: the next frames need a fresh decoder.
    Start { codec: Codec, size: (u32, u32) },
    Frame(Frame),
    /// No stream: show black.
    Stop,
}

/// Set when the decoder choked on a frame; the network thread asks for a keyframe.
pub static NEED_KEYFRAME: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Looking up the other computer, or saying hello until it answers.
    Connecting,
    /// Someone there is being asked to let us in.
    Waiting,
    Streaming,
    /// The Mac said why it can't stream (Screen Recording permission, say), or went away.
    Ended(String),
    /// Something on this side failed (no decoder, no Tailscale name).
    Failed(String),
}

/// How Tailscale reaches the Mac.
#[derive(Clone, Debug, PartialEq)]
pub enum Path {
    Unknown,
    /// Peer to peer (normal at home): fine.
    Direct,
    /// Through a Tailscale relay server (DERP): tens of ms extra; worth a warning.
    Relay(String),
    /// Not over Tailscale (the test sender on this PC, say).
    Local,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub phase: Phase,
    /// The other computer as we know it (its Tailscale name), and as it calls itself and its OS
    /// once it answers.
    pub host: String,
    pub host_name: String,
    pub host_os: Os,
    pub codec: Codec,
    pub bitrate_kbps: u32,
    pub mode: Option<Mode>,
    pub modes: Vec<Mode>,
    pub path: Path,
    pub rtt_ms: Option<f32>,
}

/// Running totals; the UI reads differences over time.
#[derive(Default)]
pub struct Counters {
    pub frames_in: AtomicU64,
    pub presented: AtomicU64,
    pub bytes: AtomicU64,
    pub lost: AtomicU64,
    pub recovered: AtomicU64,
    /// Capture on the Mac to present here, summed in µs, and how many.
    pub latency_us: AtomicU64,
    pub latency_n: AtomicU64,
    /// The worst of those since the stats log last looked (µs).
    pub latency_max_us: AtomicU64,
    /// Capture on the Mac to the whole frame here (before decoding), summed in µs, and how many.
    pub arrive_us: AtomicU64,
    pub arrive_n: AtomicU64,
    /// Keyframes asked for, and frames thrown away waiting for one.
    pub keyframe_requests: AtomicU64,
    pub dropped: AtomicU64,
    /// Time inside the decoder, summed in µs.
    pub decode_us: AtomicU64,
    /// Sound queued between network and headset (µs), and times it ran dry.
    pub audio_level_us: AtomicU64,
    pub audio_underruns: AtomicU64,
}

pub struct Shared {
    /// Pokes the UI to redraw.
    pub waker: UnboundedSender<()>,
    /// The viewer window's native handle (HWND on Windows).
    pub window: OnceLock<isize>,
    pub status: Mutex<Status>,
    pub counters: Counters,
    /// The client's clock, and the Mac's clock minus it (i64::MIN until measured).
    pub clock: OnceLock<MonoClock>,
    pub offset_us: AtomicI64,
    /// The tailnet's devices (for the Mac picker), and the address the Mac was found at.
    pub peers: Mutex<Vec<crate::tailscale::Peer>>,
    pub host_ip: Mutex<Option<std::net::IpAddr>>,
    /// Sound from the Mac on its way to the headset, and whether to play it.
    pub jitter: Mutex<Jitter>,
    pub audio_on: AtomicBool,
}

impl Shared {
    pub fn wake(&self) {
        let _ = self.waker.unbounded_send(());
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap());
        self.wake();
    }

    /// Microseconds from the Mac capturing a frame to now, once the clocks are matched.
    pub fn latency_us(&self, capture_us: u64) -> Option<u64> {
        let offset = self.offset_us.load(Ordering::Relaxed);
        let clock = self.clock.get()?;
        if offset == i64::MIN {
            return None;
        }
        let now_host = clock.now_us() as i64 + offset;
        u64::try_from(now_host - capture_us as i64).ok()
    }
}
