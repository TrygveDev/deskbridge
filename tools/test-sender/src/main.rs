//! A stand-in for the Mac: speaks the host protocol and streams what ffmpeg encodes with NVENC
//! (a moving test pattern by default), so the Windows client can be tested on this PC alone.
//!
//!     test-sender [--bind 0.0.0.0:47900] [--source testsrc|desktop|lavfi:NAME] [--loss PERCENT] [--bottleneck MBPS:QUEUE_KB] [--name NAME]
//!                 [--clipboard FILE]   (sends FILE's text to the PC's clipboard 2 s after it connects)
//!
//! Then run the client against 127.0.0.1 (or this PC's Tailscale name from another machine).
//! ffmpeg can't be asked for a keyframe, so it makes one every half second instead.
//!
//! Like the Mac, it sends a pointer image and sound (a quiet 440 Hz beep once a second), and it
//! prints the keyboard and mouse input it gets.

use std::io::Read;
use std::net::SocketAddr;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use proto::annexb::{self, AuSplitter};
use proto::clock::MonoClock;
use proto::host::{HostHandler, HostSession, StreamInfo, StreamRequest};
use proto::{Codec, DEFAULT_PORT, InputEvent, Mode};

fn clock() -> u64 {
    static C: OnceLock<MonoClock> = OnceLock::new();
    C.get_or_init(MonoClock::new).now_us()
}

const MODES: [Mode; 8] = [
    Mode::extended(2560, 1440, 120),
    Mode::extended(2560, 1440, 240),
    Mode::extended(2560, 1440, 60),
    Mode::extended(2560, 1440, 120).with_hidpi(),
    Mode::extended(1920, 1080, 120),
    Mode::extended(3840, 2160, 60),
    Mode::new(2940, 1912, 60),
    Mode::new(1470, 956, 60),
];

#[derive(Clone, Copy, PartialEq)]
enum Source {
    TestPattern,
    Desktop,
    /// Any ffmpeg lavfi source that takes size and rate, e.g. `mandelbrot` or `gradients=speed=0.01`.
    Lavfi(&'static str),
}

struct Sender {
    session: HostSession,
    source: Source,
    ffmpeg: Mutex<Option<Child>>,
    moves: AtomicU64,
    audio: AtomicBool,
}

impl Sender {
    fn kill(&self) {
        if let Some(mut c) = self.ffmpeg.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl HostHandler for Sender {
    fn start(&self, req: &StreamRequest) -> Result<StreamInfo, String> {
        self.kill();
        let mode = req.mode.filter(|m| MODES.contains(m)).unwrap_or(MODES[0]);
        eprintln!("start: {}x{} @{} extended={} arrangement={:?}", mode.width, mode.height, mode.fps, mode.extended, req.arrangement);
        let kbps = req.bitrate_kbps.max(1000);
        let encoder = match req.codec {
            Codec::Hevc => "hevc_nvenc",
            Codec::H264 => "h264_nvenc",
        };
        let format = match req.codec {
            Codec::Hevc => "hevc",
            Codec::H264 => "h264",
        };
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        match self.source {
            Source::TestPattern => {
                cmd.args(["-re", "-f", "lavfi", "-i"])
                    .arg(format!("testsrc2=size={}x{}:rate={}", mode.width, mode.height, mode.fps));
                cmd.args(["-pix_fmt", "yuv420p"]);
            }
            Source::Desktop => {
                cmd.args(["-f", "lavfi", "-i"]).arg(format!("ddagrab=output_idx=0:framerate={}", mode.fps));
            }
            Source::Lavfi(name) => {
                cmd.args(["-re", "-f", "lavfi", "-i"])
                    .arg(format!("{name}{}size={}x{}:rate={}", if name.contains('=') { ':' } else { '=' }, mode.width, mode.height, mode.fps));
                cmd.args(["-pix_fmt", "yuv420p"]);
            }
        }
        cmd.args(["-c:v", encoder, "-preset", "p1", "-tune", "ull", "-rc", "cbr", "-zerolatency", "1", "-delay", "0"])
            .args(["-bf", "0", "-forced-idr", "1"])
            .args(["-b:v", &format!("{kbps}k"), "-maxrate", &format!("{kbps}k")])
            .args(["-bufsize", &format!("{}k", (kbps / mode.fps.max(1) as u32).max(100))])
            .args(["-g", &(mode.fps / 2).max(1).to_string()])
            .args(["-bsf:v", "dump_extra=freq=keyframe", "-flush_packets", "1", "-f", format, "pipe:1"])
            .stdout(Stdio::piped())
            .stdin(Stdio::null());
        let mut child = cmd.spawn().map_err(|e| format!("couldn't run ffmpeg: {e}"))?;
        let mut out = child.stdout.take().ok_or("no ffmpeg stdout")?;
        *self.ffmpeg.lock().unwrap() = Some(child);

        let session = self.session.clone();
        let codec = req.codec;
        std::thread::spawn(move || {
            let mut splitter = AuSplitter::new(codec);
            let mut buf = vec![0u8; 256 * 1024];
            let mut frames = 0u64;
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                for au in splitter.push(&buf[..n]) {
                    let key = annexb::is_keyframe(codec, &au);
                    session.send_frame(&au, key, clock());
                    frames += 1;
                }
            }
            eprintln!("ffmpeg ended after {frames} frames");
        });
        let mut modes = MODES.to_vec();
        if self.source == Source::Desktop {
            modes.retain(|m| m.width == mode.width && m.height == mode.height);
        }
        Ok(StreamInfo { codec: req.codec, mode, modes })
    }

    fn stop(&self) {
        eprintln!("stopped");
        self.kill();
    }

    fn keyframe(&self) {}

    fn set_bitrate(&self, _kbps: u32) {}

    fn input(&self, e: &InputEvent) {
        let moves = self.moves.swap(0, Ordering::Relaxed);
        eprintln!("input: {e:?}  (after {moves} pointer moves)");
    }

    fn mouse_move(&self, _x: u16, _y: u16) {
        self.moves.fetch_add(1, Ordering::Relaxed);
    }

    fn audio(&self, enabled: bool, mute_mac: bool) {
        eprintln!("sound: enabled {enabled}, mute the Mac {mute_mac}");
        self.audio.store(enabled, Ordering::Relaxed);
    }

    fn clipboard(&self, text: String) {
        let head: String = text.chars().take(60).collect();
        eprintln!("clipboard from the PC: {} bytes, fnv {:016x}, starts {head:?}", text.len(), fnv(text.as_bytes()));
    }
}

/// FNV-1a, to tell whole texts apart in the log.
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| (h ^ x as u64).wrapping_mul(0x100_0000_01b3))
}

/// A plain arrow, 20 x 28, black with a white outline, tip at the hot spot.
fn arrow() -> (Vec<u8>, u16, u16) {
    let (w, h) = (20usize, 28usize);
    let inside = |x: f32, y: f32| y >= 0.0 && x >= 0.0 && x <= y * 0.62 && y <= 22.0 - x * 0.4;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let o = (y * w + x) * 4;
            if inside(fx - 1.5, fy - 1.5) {
                rgba[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
            } else if inside(fx, fy) || inside(fx - 3.0, fy - 3.0) {
                rgba[o..o + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    (rgba, w as u16, h as u16)
}

/// A beep's worth of sound every second, in 10 ms buffers, as the Mac's capture would deliver.
fn beeps(session: HostSession, sender: Arc<Sender>) {
    let start = Instant::now();
    let mut sent_frames = 0u64;
    let mut phase = 0f32;
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let due = start.elapsed().as_micros() as u64 * 48 / 1000;
        let n = (due - sent_frames) as usize;
        let mut pcm = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = (sent_frames + i as u64) % 48_000;
            let v = if t < 7_200 { (phase.sin() * 6000.0) as i16 } else { 0 };
            phase = (phase + 440.0 * std::f32::consts::TAU / 48_000.0) % std::f32::consts::TAU;
            pcm.push(v);
            pcm.push(v);
        }
        sent_frames += n as u64;
        if sender.audio.load(Ordering::Relaxed) {
            session.send_audio(&pcm, clock());
        }
    }
}

fn main() {
    let mut bind: SocketAddr = ([0, 0, 0, 0], DEFAULT_PORT).into();
    let mut source = Source::TestPattern;
    let mut loss = 0.0f32;
    let mut bottleneck: Option<(f64, f64)> = None;
    let mut clipboard: Option<String> = None;
    let mut name = String::from("Test stream");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--bind" => bind = args.next().and_then(|v| v.parse().ok()).expect("--bind IP:PORT"),
            "--source" => {
                source = match args.next().as_deref() {
                    Some("desktop") => Source::Desktop,
                    Some(v) if v.starts_with("lavfi:") => Source::Lavfi(v[6..].to_string().leak()),
                    _ => Source::TestPattern,
                }
            }
            "--loss" => loss = args.next().and_then(|v| v.parse().ok()).expect("--loss PERCENT"),
            "--name" => name = args.next().expect("--name NAME"),
            "--clipboard" => {
                let path = args.next().expect("--clipboard FILE");
                clipboard = Some(std::fs::read_to_string(&path).expect("read --clipboard FILE"));
            }
            // A narrow link with a small queue, as the Mac's Wi-Fi uplink can be: 80:48.
            "--bottleneck" => {
                let v = args.next().unwrap_or_default();
                let (m, q) = v.split_once(':').expect("--bottleneck MBPS:QUEUE_KB");
                bottleneck = Some((m.parse().expect("MBPS"), q.parse().expect("QUEUE_KB")));
            }
            _ => {
                eprintln!("usage: test-sender [--bind IP:PORT] [--source testsrc|desktop|lavfi:NAME] [--loss PERCENT] [--bottleneck MBPS:QUEUE_KB]");
                std::process::exit(2);
            }
        }
    }
    let session = HostSession::bind(bind, clock).expect("bind");
    session.simulate_loss(loss);
    session.set_name(&name);
    if let Some(text) = clipboard {
        let s = session.clone();
        std::thread::spawn(move || {
            while !s.streaming() {
                std::thread::sleep(Duration::from_millis(100));
            }
            std::thread::sleep(Duration::from_secs(2));
            eprintln!("clipboard to the PC: {} bytes, fnv {:016x}", text.len(), fnv(text.as_bytes()));
            s.send_clipboard(&text);
        });
    }
    if let Some((mbps, kb)) = bottleneck {
        session.simulate_bottleneck(mbps, kb);
        eprintln!("video through a {mbps} Mbps link with a {kb} KB queue");
    }
    eprintln!("test sender listening on {} (dropping {loss}% of video datagrams)", session.local_addr().unwrap());
    let sender = Arc::new(Sender {
        session: session.clone(),
        source,
        ffmpeg: Mutex::new(None),
        moves: AtomicU64::new(0),
        audio: AtomicBool::new(false),
    });
    let (rgba, w, h) = arrow();
    session.set_cursor(&rgba, w, h, 1, 1);
    session.spawn(sender.clone());
    let s = session.clone();
    std::thread::spawn(move || beeps(s, sender));
    loop {
        std::thread::park();
    }
}
