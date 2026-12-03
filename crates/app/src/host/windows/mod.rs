//! Sharing a Windows PC: DXGI Desktop Duplication captures the primary monitor, the D3D11
//! video processor scales it to NV12 on the GPU, the GPU's hardware encoder (a Media
//! Foundation MFT) encodes it, `SendInput` takes the viewer's keyboard and mouse, WASAPI
//! loopback the sound, and the clipboard goes both ways.
//!
//! What Windows doesn't let an ordinary (not elevated) app do: capture or control the secure
//! desktop (UAC prompts, the lock screen, Ctrl+Alt+Del), or send input to elevated windows.

mod capture;
mod cursor;
mod encoder;
mod input;
mod sound;

use std::sync::{Arc, Mutex, Once};

use proto::host::{HostHandler, HostSession, StreamInfo, StreamRequest};
use proto::{InputEvent, Mode};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_NOSOCKET, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

use crate::platform::clipboard::Watcher;
use capture::{Capture, Config, Gpu};
use cursor::Raw;
use encoder::Encoder;
use input::Injector;
use sound::{Loopback, Mute};


/// The performance counter now, and its ticks per second.
fn qpc() -> (i64, i64) {
    let (mut now, mut freq) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut now);
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    (now, freq)
}

/// The performance counter in 100 ns units (as WASAPI stamps packets).
fn qpc_now_100ns() -> u64 {
    let (now, freq) = qpc();
    (now.max(0) as u128 * 10_000_000 / freq.max(1) as u128) as u64
}

/// What the mode menu offers for a `width`×`height` monitor at `rate` Hz: its own size (the
/// default, first), then smaller ones of its shape (for a slower network), each at its rate
/// and at 60.
pub fn modes(width: u32, height: u32, rate: u32) -> Vec<Mode> {
    let even = |v: u32| (v & !1).clamp(2, u16::MAX as u32 - 1) as u16;
    let rate = rate.clamp(1, u16::MAX as u32) as u16;
    let rates: Vec<u16> = if rate == 60 { vec![60] } else { vec![rate, 60] };
    let mut sizes = vec![(even(width), even(height))];
    for w in [2560u32, 1920, 1280] {
        if w < width {
            sizes.push((even(w), even((w as u64 * height as u64 / width.max(1) as u64) as u32)));
        }
    }
    let mut out = Vec::new();
    for (w, h) in sizes {
        for &r in &rates {
            let m = Mode::new(w, h, r);
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

struct Running {
    // The capture first: it feeds the encoder.
    _capture: Capture,
    encoder: Arc<Encoder>,
}

struct Host {
    session: HostSession,
    running: Mutex<Option<Running>>,
    input: Arc<Injector>,
    pointer: Arc<Mutex<Option<Raw>>>,
    sound: Mutex<Option<Loopback>>,
    mute: Mutex<Option<Mute>>,
    clipboard: Option<Watcher>,
}

impl Host {
    fn stop_capture(&self) {
        if self.running.lock().unwrap().take().is_some() {
            eprintln!("capture stopped");
        }
    }

    fn build(&self, req: &StreamRequest) -> anyhow::Result<(Running, StreamInfo)> {
        let (adapter, output, display) = capture::primary()?;
        let modes = modes(display.rect.width as u32, display.rect.height as u32, display.refresh);
        let mode = req.mode.filter(|m| modes.contains(m)).unwrap_or(modes[0]);
        let gpu = Gpu::new(&adapter)?;
        let session = self.session.clone();
        let encoder = Arc::new(Encoder::new(
            &gpu.device,
            gpu.luid,
            req.codec,
            (mode.width as u32, mode.height as u32),
            mode.fps as u32,
            req.bitrate_kbps,
            Box::new(move |data, key, capture_us| {
                session.send_frame(data, key, capture_us);
            }),
        )?);
        let codec = encoder.codec;
        let capture = Capture::start(
            gpu,
            output,
            Config {
                session: self.session.clone(),
                encoder: encoder.clone(),
                input: self.input.clone(),
                size: (mode.width as u32, mode.height as u32),
                fps: mode.fps as u32,
                pointer: self.pointer.clone(),
            },
        )?;
        Ok((Running { _capture: capture, encoder }, StreamInfo { codec, mode, modes }))
    }
}

impl HostHandler for Host {
    fn start(&self, req: &StreamRequest) -> Result<StreamInfo, String> {
        self.stop_capture();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let (running, info) = self.build(req).map_err(|e| format!("Couldn't share this PC's screen: {e:#}"))?;
        *self.running.lock().unwrap() = Some(running);
        if let Some(c) = &self.clipboard {
            c.set_enabled(true);
        }
        Ok(info)
    }

    fn stop(&self) {
        self.stop_capture();
        if let Some(c) = &self.clipboard {
            c.set_enabled(false);
        }
        *self.sound.lock().unwrap() = None;
        *self.mute.lock().unwrap() = None;
    }

    fn keyframe(&self) {
        let enc = self.running.lock().unwrap().as_ref().map(|r| r.encoder.clone());
        if let Some(e) = enc {
            e.request_keyframe();
        }
    }

    fn set_bitrate(&self, kbps: u32) {
        let enc = self.running.lock().unwrap().as_ref().map(|r| r.encoder.clone());
        if let Some(e) = enc {
            e.set_bitrate(kbps);
        }
    }

    fn input(&self, e: &InputEvent) {
        self.input.apply(e);
    }

    fn mouse_move(&self, x: u16, y: u16) {
        self.input.mouse_move(x, y);
    }

    fn audio(&self, enabled: bool, mute: bool) {
        {
            let mut sound = self.sound.lock().unwrap();
            if enabled && sound.is_none() {
                *sound = Some(Loopback::start(self.session.clone()));
            } else if !enabled {
                *sound = None;
            }
        }
        let mut m = self.mute.lock().unwrap();
        if enabled && mute {
            if m.is_none() {
                *m = Mute::new();
            }
        } else {
            *m = None;
        }
    }

    fn clipboard(&self, text: String) {
        if let Some(c) = &self.clipboard {
            c.set_text(text);
        }
    }
}

/// Starts sharing this PC through `session`.
pub fn start(session: HostSession) -> Result<Arc<dyn HostHandler>, String> {
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        // Physical pixels everywhere (the monitor's place, the virtual desktop for SendInput).
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
            eprintln!("MFStartup: {e}");
        }
    });
    // Fail early, with a reason, rather than when someone connects.
    let display = capture::check().map_err(|e| format!("{e:#}"))?;
    eprintln!(
        "sharing the {}×{} monitor at {} Hz",
        display.rect.width, display.rect.height, display.refresh
    );
    // DESKBRIDGE_NO_CLIPBOARD=1 leaves the clipboard alone (testing on a PC that's in use).
    let clipboard = if std::env::var_os("DESKBRIDGE_NO_CLIPBOARD").is_some() {
        eprintln!("clipboard: not shared (DESKBRIDGE_NO_CLIPBOARD)");
        None
    } else {
        let s = session.clone();
        Some(Watcher::start(false, Box::new(move |text| s.send_clipboard(&text))))
    };
    Ok(Arc::new(Host {
        session,
        running: Mutex::new(None),
        input: Arc::new(Injector::new()),
        pointer: Arc::new(Mutex::new(None)),
        sound: Mutex::new(None),
        mute: Mutex::new(None),
        clipboard,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_for_a_1440p_144hz_monitor() {
        assert_eq!(
            modes(2560, 1440, 144),
            vec![
                Mode::new(2560, 1440, 144),
                Mode::new(2560, 1440, 60),
                Mode::new(1920, 1080, 144),
                Mode::new(1920, 1080, 60),
                Mode::new(1280, 720, 144),
                Mode::new(1280, 720, 60),
            ]
        );
    }

    #[test]
    fn modes_keep_the_monitors_shape() {
        let m = modes(3840, 2400, 60);
        assert_eq!(m[0], Mode::new(3840, 2400, 60));
        assert_eq!(&m[1..], &[Mode::new(2560, 1600, 60), Mode::new(1920, 1200, 60), Mode::new(1280, 800, 60)]);
        // Odd sizes become even (NV12 needs it); a small screen offers only itself.
        assert_eq!(modes(1366, 768, 60)[..2], [Mode::new(1366, 768, 60), Mode::new(1280, 718, 60)]);
        assert_eq!(modes(1280, 720, 60), vec![Mode::new(1280, 720, 60)]);
        assert!(modes(1281, 721, 75).iter().all(|m| m.width % 2 == 0 && m.height % 2 == 0));
    }

    /// A whole session against this PC's real screen, encoder and sound (read only: no input
    /// is sent, the clipboard is left alone). Needs a monitor and a GPU encoder, so it's run
    /// by hand: `cargo test -p deskbridge live_session -- --ignored --nocapture`.
    #[derive(Debug, Default)]
    struct Counts {
        started: Option<Mode>,
        modes: Vec<Mode>,
        frames: u32,
        keys: u32,
        sps: u32,
        audio: usize,
        cursors: u32,
    }

    fn pump(client: &mut proto::client::Client, codec: proto::Codec, d: std::time::Duration, n: &mut Counts) {
        use proto::client::ClientEvent;
        let until = std::time::Instant::now() + d;
        while std::time::Instant::now() < until {
            client.poll(&mut |e| match e {
                ClientEvent::Started { codec: c, mode, .. } => {
                    assert_eq!(c, codec, "a GPU that encodes HEVC encodes H.264 too");
                    n.started = Some(mode);
                }
                ClientEvent::Modes { modes, .. } => n.modes = modes,
                ClientEvent::Frame(f) => {
                    n.frames += 1;
                    if f.keyframe {
                        n.keys += 1;
                        n.sps += proto::annexb::has_sps(codec, &f.data) as u32;
                    }
                }
                ClientEvent::Audio(a) => n.audio += a.len(),
                ClientEvent::Cursor(_) => n.cursors += 1,
                _ => {}
            });
        }
    }

    #[test]
    #[ignore]
    fn live_session() {
        use proto::client::{Client, ClientConfig};
        use proto::{Codec, Os};
        use std::time::Duration;

        unsafe {
            std::env::set_var("DESKBRIDGE_NO_CLIPBOARD", "1");
            std::env::set_var("DESKBRIDGE_DRY_INPUT", "1");
        }
        let session = HostSession::bind("127.0.0.1:0".parse().unwrap(), crate::host::now_us).unwrap();
        session.spawn(start(session.clone()).unwrap());
        for codec in [Codec::Hevc, Codec::H264] {
            let mut client = Client::connect(ClientConfig {
                host: session.local_addr().unwrap(),
                codec,
                bitrate_kbps: 20_000,
                fec_percent: 10,
                mode: None,
                arrangement: Default::default(),
                audio: true,
                mute_mac: false,
                name: "live test".into(),
                os: Os::Windows,
            })
            .unwrap();
            let mut n = Counts::default();
            pump(&mut client, codec, Duration::from_secs(2), &mut n);
            let first = n.started.expect("never started");
            eprintln!(
                "{}: {} {} frames, {} keyframes ({} with SPS), {} ms of sound, {} pointer shapes",
                codec.name(),
                first.label(),
                n.frames,
                n.keys,
                n.sps,
                n.audio / 96,
                n.cursors
            );
            assert!(n.frames >= 1 && n.keys >= 1 && n.sps == n.keys, "{n:?}");
            assert!(n.audio >= 48_000 * 2, "only {} samples of sound in 2 s", n.audio);
            // Input through the whole path, logged rather than injected (F24 does nothing anyway).
            assert!(input::dry_run());
            let link = client.input();
            link.send(InputEvent::Key { code: proto::keys::hid::F24, down: true, repeat: false });
            link.send(InputEvent::Key { code: proto::keys::hid::F24, down: false, repeat: false });
            link.mouse_move(32768, 32768);
            link.send(InputEvent::ReleaseAll);
            // A keyframe when asked, even with the screen still.
            let before = n.keys;
            client.request_keyframe();
            client.set_bitrate(10_000);
            pump(&mut client, codec, Duration::from_millis(500), &mut n);
            assert!(n.keys > before, "no keyframe on request");
            // Another mode.
            let other = *n.modes.iter().find(|m| m.width < first.width).expect("a smaller mode");
            client.set_mode(other);
            n.started = None;
            let before = n.frames;
            pump(&mut client, codec, Duration::from_secs(1), &mut n);
            assert_eq!(n.started, Some(other));
            assert!(n.frames > before, "no frames after the mode change");
            client.disconnect();
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    #[test]
    fn qpc_converts_to_100ns() {
        let a = qpc_now_100ns();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = qpc_now_100ns();
        assert!((150_000..2_000_000).contains(&(b - a)), "{}", b - a);
    }
}
