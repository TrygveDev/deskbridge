//! Sharing a Mac: ScreenCaptureKit captures a display (a virtual one at the viewer's monitor
//! size, mirrored or beside the Mac's own screen, or the Mac's own screen), VideoToolbox
//! encodes it, and the viewer's keyboard and mouse are posted as Quartz events.
//!
//! macOS asks for two permissions the first time: Screen & System Audio Recording (picture
//! and sound) and Accessibility (keyboard and mouse). Some of this has to happen on the main
//! thread (the pointer's shape, the keyboard layout, the clipboard): the app calls `tick`.

mod awdl;
mod capture;
mod clipboard;
mod cursor;
mod encoder;
mod input;
mod layout;
mod sound;
mod vdisplay;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2_core_media::CMClock;
use proto::host::{HostHandler, HostSession, StreamInfo, StreamRequest};
use proto::{Arrangement, InputEvent, Mode, Os};

use awdl::Awdl;
use capture::{Capture, Display};
use clipboard::{Clipboard, FromPc};
use encoder::{Encoder, Feeder};
use input::Injector;
use sound::Mute;
use vdisplay::VirtualDisplay;

/// Runs of this program as a helper (another process, for things the main one may not do):
/// returns the exit code if this is one.
pub fn helper_main() -> Option<i32> {
    let all: Vec<String> = std::env::args().skip(1).collect();
    match all.first().map(String::as_str) {
        Some("--awdl-guard") => Some(awdl::guard_main()),
        Some("--pick-mode") => Some(vdisplay::pick_mode_main(&all[1..])),
        Some("--arrange") => Some(vdisplay::arrange_main(&all[1..])),
        _ => None,
    }
}

/// Whether macOS lets this app record the screen, and post keyboard and mouse events.
pub fn permissions() -> (bool, bool) {
    (capture::allowed(), input::allowed(false))
}

/// Asks macOS for both permissions (it shows its prompts once; after that, System Settings).
pub fn request_permissions() {
    capture::request();
    input::allowed(true);
}

/// The Mac's host clock in µs: the same clock ScreenCaptureKit stamps frames with.
pub fn clock() -> u64 {
    let t = unsafe { CMClock::host_time_clock().time() };
    time_us(t.value, t.timescale)
}

fn time_us(value: i64, timescale: i32) -> u64 {
    if timescale <= 0 { 0 } else { (value as i128 * 1_000_000 / timescale as i128) as u64 }
}

/// The extended display's modes; the first is the default. 2560×1440 is the PC monitor's
/// own size; HiDPI draws it at twice that and scales down, for sharper text.
fn extended_modes() -> Vec<Mode> {
    vec![
        Mode::extended(2560, 1440, 120),
        Mode::extended(2560, 1440, 240),
        Mode::extended(2560, 1440, 60),
        Mode::extended(2560, 1440, 120).with_hidpi(),
        Mode::extended(2560, 1440, 60).with_hidpi(),
        Mode::extended(1920, 1080, 240),
        Mode::extended(1920, 1080, 120),
        Mode::extended(1920, 1080, 60),
        Mode::extended(3840, 2160, 60),
    ]
}

/// Mirroring the built-in screen: its full resolution, three quarters, and its "looks like"
/// size, at 60 fps (the panel's rate).
fn builtin_modes(d: &Display) -> Vec<Mode> {
    let even = |v: u32| (v & !1) as u16;
    let (pw, ph) = d.pixels;
    let mut modes = vec![
        Mode::new(even(pw), even(ph), 60),
        Mode::new(even(pw * 3 / 4), even(ph * 3 / 4), 60),
        Mode::new(even(d.points.0), even(d.points.1), 60),
    ];
    modes.dedup();
    modes
}

/// How long the extended display stays after the PC leaves, so a reconnect (or a quick
/// restart of the app) doesn't send every window back to the built-in screen and out again.
const DISPLAY_LINGER: Duration = Duration::from_secs(15);

struct Running {
    // Capture first: it feeds the encoder.
    _capture: Capture,
    // Then the feeder, which hands the encoder the newest frame.
    _feeder: Feeder,
    encoder: Arc<Encoder>,
}

struct Host {
    session: HostSession,
    running: Mutex<Option<Running>>,
    display: Arc<Mutex<Option<(VirtualDisplay, Option<Mode>)>>>,
    /// Bumped by every start and stop; a lingering display goes only if nothing happened since.
    epoch: Arc<AtomicU64>,
    input: Arc<Injector>,
    /// Stream pixels per point on the display being streamed (for the pointer's size).
    cursor_scale: Arc<AtomicU32>,
    /// The PC draws the pointer (we send its shape); else it's in the video.
    cursor_shapes: Arc<AtomicBool>,
    mute: Mutex<Option<Mute>>,
    /// The Mac's own screen: its id and the modes for mirroring it. Found while it's a
    /// screen of its own: mirroring the extended display, ScreenCaptureKit doesn't list it,
    /// and its mode is the extended display's.
    screen: Mutex<Option<(u32, Vec<Mode>)>>,
    /// AirDrop's Wi-Fi link, off while the PC streams (None: left alone).
    awdl: Option<Awdl>,
    /// Text copied on the PC, for the main thread to put on the Mac's clipboard.
    clipboard: FromPc,
}

impl Host {
    /// The Mac's own screen's id, and its modes.
    fn screen(&self) -> Result<(u32, Vec<Mode>), String> {
        let mut screen = self.screen.lock().unwrap();
        if screen.is_none() {
            // Before the first session makes the extended display, or none is made yet.
            let d = capture::builtin_display()?;
            *screen = Some((d.id, builtin_modes(&d)));
        }
        Ok(screen.clone().expect("found above"))
    }

    /// The extended display in `mode`, made if need be, arranged with the Mac's own `screen`.
    fn extended(&self, mode: Mode, screen: u32, how: Arrangement) -> Result<Display, String> {
        let mut slot = self.display.lock().unwrap();
        if slot.is_none() {
            let vd = VirtualDisplay::create()?;
            eprintln!("added the extended display (id {})", vd.id);
            *slot = Some((vd, None));
        }
        let (vd, current) = slot.as_mut().expect("made above");
        if *current != Some(mode) {
            vd.set_mode(mode.width as u32, mode.height as u32, mode.fps as u32, mode.hidpi)?;
            *current = Some(mode);
        }
        if let Err(e) = vd.arrange(screen, how) {
            eprintln!("couldn't arrange the displays as {how:?} ({e}); see System Settings › Displays");
        }
        capture::display_by_id(vd.id)
    }

    fn stop_capture(&self) {
        if self.running.lock().unwrap().take().is_some() {
            eprintln!("capture stopped");
        }
    }
}

impl HostHandler for Host {
    fn start(&self, req: &StreamRequest) -> Result<StreamInfo, String> {
        self.stop_capture();
        self.epoch.fetch_add(1, Ordering::Relaxed);
        if let Some(a) = &self.awdl {
            a.streaming(true);
        }
        let (screen, builtin) = self.screen()?;
        let mut modes = extended_modes();
        modes.extend(builtin);
        let mut mode = req.mode.filter(|m| modes.contains(m)).unwrap_or(modes[0]);
        let display = if mode.extended {
            match self.extended(mode, screen, req.arrangement) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("no extended display ({e}); mirroring the built-in screen instead");
                    *self.display.lock().unwrap() = None;
                    mode = modes.iter().copied().find(|m| !m.extended).unwrap_or(mode);
                    capture::display_by_id(screen)?
                }
            }
        } else {
            // Mirroring: no extended display. (The Mac's screen is back on its own once
            // it's gone, which display_by_id waits for.)
            if self.display.lock().unwrap().take().is_some() {
                eprintln!("removed the extended display");
            }
            capture::display_by_id(screen)?
        };
        self.input.set_display(display.id);
        // A PC types its own layout's symbols; a Mac's keyboard is laid out as this one is.
        self.input.set_pc_layout(if req.viewer.os == Os::MacOs { None } else { Some(&layout::NORWEGIAN) });
        let scale = mode.width as f32 / display.points.0.max(1) as f32;
        self.cursor_scale.store(scale.to_bits(), Ordering::Relaxed);
        let shapes = self.cursor_shapes.load(Ordering::Relaxed);
        if !shapes {
            // Tell the PC to hide its pointer over the picture: the Mac draws it.
            self.session.set_cursor(&[], 0, 0, 0, 0);
        }

        let session = self.session.clone();
        let encoder = Arc::new(Encoder::new(
            req.codec,
            mode.width as u32,
            mode.height as u32,
            mode.fps as u32,
            req.bitrate_kbps,
            Box::new(move |data, key, capture_us| {
                session.send_frame(data, key, capture_us);
            }),
        )?);
        let feeder = Feeder::new(encoder.clone());
        let feed = feeder.input();
        let session = self.session.clone();
        let capture = capture::start(
            &display,
            mode.width as u32,
            mode.height as u32,
            mode.fps as u32,
            !shapes,
            Box::new(move |sample| unsafe {
                if let Some(image) = sample.image_buffer() {
                    let pts = sample.presentation_time_stamp();
                    feed.push(&image, time_us(pts.value, pts.timescale));
                }
            }),
            Box::new(move |sample| {
                let mut pcm = Vec::new();
                if sound::append_pcm(sample, &mut pcm) {
                    let pts = unsafe { sample.presentation_time_stamp() };
                    session.send_audio(&pcm, time_us(pts.value, pts.timescale));
                }
            }),
        )?;
        *self.running.lock().unwrap() = Some(Running { _capture: capture, _feeder: feeder, encoder });
        Ok(StreamInfo { codec: req.codec, mode, modes })
    }

    fn stop(&self) {
        self.stop_capture();
        if let Some(a) = &self.awdl {
            a.streaming(false);
        }
        // Keep the extended display a while, in case the PC is back in a moment.
        let epoch = self.epoch.fetch_add(1, Ordering::Relaxed) + 1;
        let (display, current) = (self.display.clone(), self.epoch.clone());
        std::thread::spawn(move || {
            std::thread::sleep(DISPLAY_LINGER);
            if current.load(Ordering::Relaxed) == epoch && display.lock().unwrap().take().is_some() {
                eprintln!("removed the extended display");
            }
        });
    }

    fn keyframe(&self) {
        let enc = self.running.lock().unwrap().as_ref().map(|r| r.encoder.clone());
        if let Some(e) = enc {
            e.request_keyframe();
        }
    }

    fn set_bitrate(&self, kbps: u32) {
        if let Some(r) = self.running.lock().unwrap().as_ref() {
            r.encoder.set_bitrate(kbps);
        }
    }

    fn input(&self, e: &InputEvent) {
        self.input.apply(e);
    }

    fn mouse_move(&self, x: u16, y: u16) {
        self.input.mouse_move(x, y);
    }

    fn clipboard(&self, text: String) {
        self.clipboard.put(text);
    }

    fn audio(&self, enabled: bool, mute_mac: bool) {
        let mut mute = self.mute.lock().unwrap();
        if enabled && mute_mac {
            if mute.is_none() {
                *mute = Mute::new();
            }
        } else {
            *mute = None;
        }
    }
}


/// What the main thread watches while sharing.
struct MainThread {
    session: HostSession,
    injector: Arc<Injector>,
    clipboard: Clipboard,
    cursor_scale: Arc<AtomicU32>,
    cursor_shapes: Arc<AtomicBool>,
    last_cursor: Option<(cursor::Shape, u32)>,
    last_poll: Instant,
    last_layout: Instant,
}

// Touched only on the main thread, through the lock.
unsafe impl Send for MainThread {}

static MAIN: Mutex<Option<MainThread>> = Mutex::new(None);

/// Starts sharing this Mac through `session`.
pub fn start(session: HostSession) -> Result<Arc<dyn HostHandler>, String> {
    // Fail early on a missing permission, with the fix, rather than when someone connects.
    let screen = capture::builtin_display().map_err(|e| e.to_string())?;
    let screen = Some((screen.id, builtin_modes(&screen)));
    let shapes = cursor::current(1.0).is_some();
    let cursor_scale = Arc::new(AtomicU32::new(1.0f32.to_bits()));
    let cursor_shapes = Arc::new(AtomicBool::new(shapes));
    let injector = Arc::new(Injector::new(Some(&layout::NORWEGIAN)));
    let from_pc = FromPc::default();
    let host = Arc::new(Host {
        session: session.clone(),
        running: Mutex::new(None),
        display: Arc::new(Mutex::new(None)),
        epoch: Arc::new(AtomicU64::new(0)),
        input: injector.clone(),
        cursor_scale: cursor_scale.clone(),
        cursor_shapes: cursor_shapes.clone(),
        mute: Mutex::new(None),
        screen: Mutex::new(screen),
        awdl: Some(Awdl::start()),
        clipboard: from_pc.clone(),
    });
    *MAIN.lock().unwrap() = Some(MainThread {
        session,
        injector,
        clipboard: Clipboard::new(from_pc),
        cursor_scale,
        cursor_shapes,
        last_cursor: None,
        last_poll: Instant::now(),
        last_layout: Instant::now() - Duration::from_secs(1),
    });
    Ok(host)
}

/// Sharing stopped: the main thread has nothing to watch.
pub fn stopped() {
    *MAIN.lock().unwrap() = None;
}

/// The main thread's part, every few ms while sharing: the keyboard layout (to type a PC's
/// symbols), the clipboard, and the pointer's shape.
/// Someone is viewing this Mac: `tick` wants a short beat (pointer shapes, clipboard).
pub fn streaming() -> bool {
    MAIN.lock().unwrap().as_ref().is_some_and(|m| m.session.streaming())
}

pub fn tick() {
    let mut main = MAIN.lock().unwrap();
    let Some(m) = main.as_mut() else { return };
    if m.last_layout.elapsed() > Duration::from_millis(500) {
        m.last_layout = Instant::now();
        let id = layout::current_id();
        if id.is_some() && id != m.injector.mac_layout() {
            m.injector.set_mac_layout(layout::current(m.injector.keyboard_type()));
        }
    }
    let session = m.session.clone();
    m.clipboard.poll(session.streaming(), |text| session.send_clipboard(text));
    if !m.cursor_shapes.load(Ordering::Relaxed) {
        return;
    }
    let every = if session.streaming() { Duration::from_millis(16) } else { Duration::from_millis(250) };
    if m.last_poll.elapsed() < every {
        return;
    }
    m.last_poll = Instant::now();
    let scale_bits = m.cursor_scale.load(Ordering::Relaxed);
    if let Some(shape) = cursor::current(f32::from_bits(scale_bits) as f64) {
        let same = m.last_cursor.as_ref().is_some_and(|(s, b)| *s == shape && *b == scale_bits);
        if !same {
            session.set_cursor(&shape.rgba, shape.width, shape.height, shape.hot_x, shape.hot_y);
            m.last_cursor = Some((shape, scale_bits));
        }
    }
}
