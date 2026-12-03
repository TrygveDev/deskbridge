//! macbridge for macOS: streams this Mac's screen and sound to the macbridge app on a Windows
//! PC over Tailscale, and takes the PC's keyboard and mouse.
//!
//!     macbridge-host [--bind IP:PORT] [--video-cursor] [--pc-keyboard norwegian|mac] [--keep-awdl]
//!
//! It listens on this Mac's Tailscale address (so only your tailnet can reach it) and waits
//! for the Windows app; it only captures while a viewer is connected.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("macbridge-host runs on macOS.");
}

#[cfg(target_os = "macos")]
mod awdl;
#[cfg(target_os = "macos")]
mod capture;
#[cfg(target_os = "macos")]
mod clipboard;
#[cfg(target_os = "macos")]
mod cursor;
#[cfg(target_os = "macos")]
mod encoder;
#[cfg(target_os = "macos")]
mod input;
#[cfg(target_os = "macos")]
mod layout;
#[cfg(target_os = "macos")]
mod sound;
#[cfg(target_os = "macos")]
mod vdisplay;

#[cfg(target_os = "macos")]
fn main() {
    host::main();
}

#[cfg(target_os = "macos")]
mod host {
    use std::net::{IpAddr, SocketAddr};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
    use objc2_core_media::CMClock;
    use proto::host::{HostHandler, HostSession, StreamInfo, StreamRequest};
    use proto::{Arrangement, DEFAULT_PORT, InputEvent, Mode};

    use crate::awdl::Awdl;
    use crate::capture::{self, Capture, Display};
    use crate::clipboard::{Clipboard, FromPc};
    use crate::encoder::{Encoder, Feeder};
    use crate::input::{self, Injector};
    use crate::layout;
    use crate::sound::{self, Mute};
    use crate::vdisplay::VirtualDisplay;
    use crate::cursor;

    /// The Mac's host clock in µs: the same clock ScreenCaptureKit stamps frames with.
    fn clock() -> u64 {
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

    /// This Mac's Tailscale IPv4 address, from the Tailscale CLI (Homebrew's or the app's).
    fn tailscale_ip() -> Option<IpAddr> {
        for exe in ["tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale"] {
            if let Ok(out) = Command::new(exe).args(["ip", "-4"]).output()
                && out.status.success()
                && let Some(ip) = String::from_utf8_lossy(&out.stdout).lines().next().and_then(|l| l.trim().parse().ok())
            {
                return Some(ip);
            }
        }
        None
    }

    pub fn main() {
        let all: Vec<String> = std::env::args().skip(1).collect();
        if all.first().map(String::as_str) == Some("--awdl-guard") {
            std::process::exit(crate::awdl::guard_main());
        }
        if all.first().map(String::as_str) == Some("--pick-mode") {
            std::process::exit(crate::vdisplay::pick_mode_main(&all[1..]));
        }
        if all.first().map(String::as_str) == Some("--arrange") {
            std::process::exit(crate::vdisplay::arrange_main(&all[1..]));
        }
        let mut bind: Option<SocketAddr> = None;
        let mut video_cursor = false;
        let mut keep_awdl = false;
        // The PC keyboard's layout (its symbols are typed as printed), or "mac" to send keys
        // as they are, for a Mac input source that matches the PC keyboard.
        let mut pc_keyboard = Some(&layout::NORWEGIAN);
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            match a.as_str() {
                "--bind" => bind = args.next().and_then(|v| v.parse().ok()),
                "--video-cursor" => video_cursor = true,
                "--keep-awdl" => keep_awdl = true,
                "--pc-keyboard" => match args.next().as_deref() {
                    Some("mac") => pc_keyboard = None,
                    Some(name) if layout::by_name(name).is_some() => pc_keyboard = layout::by_name(name),
                    _ => {
                        eprintln!("--pc-keyboard: norwegian or mac");
                        std::process::exit(2);
                    }
                },
                _ => {
                    eprintln!("usage: macbridge-host [--bind IP:PORT] [--video-cursor] [--pc-keyboard norwegian|mac] [--keep-awdl]");
                    std::process::exit(2);
                }
            }
        }
        let bind = bind.unwrap_or_else(|| match tailscale_ip() {
            Some(ip) => SocketAddr::new(ip, DEFAULT_PORT),
            None => {
                eprintln!("warning: no Tailscale address found; listening on every network");
                SocketAddr::new([0, 0, 0, 0].into(), DEFAULT_PORT)
            }
        });
        // Fail early on a missing permission, with the fix, rather than when the PC connects.
        let mut screen = None;
        match capture::builtin_display() {
            Ok(d) => {
                eprintln!("display: {}×{} pixels ({}×{} points)", d.pixels.0, d.pixels.1, d.points.0, d.points.1);
                screen = Some((d.id, builtin_modes(&d)));
            }
            Err(e) => eprintln!("{e}"),
        }
        if !input::allowed(true) {
            eprintln!(
                "Keyboard and mouse from the PC need Accessibility: turn it on for this app (or your terminal) \
                 in System Settings › Privacy & Security › Accessibility, then restart it."
            );
        }
        let shapes = !video_cursor && cursor::current(1.0).is_some();
        if !shapes && !video_cursor {
            eprintln!("this macOS doesn't share the pointer's shape; it'll be drawn into the video instead");
        }

        let session = match HostSession::bind(bind, clock) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("couldn't listen on {bind}: {e}");
                std::process::exit(1);
            }
        };
        eprintln!("macbridge host listening on {bind}; waiting for the PC");
        let cursor_scale = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let cursor_shapes = Arc::new(AtomicBool::new(shapes));
        let injector = Arc::new(Injector::new(pc_keyboard));
        let from_pc = FromPc::default();
        let mut clipboard = Clipboard::new(from_pc.clone());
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
            awdl: (!keep_awdl).then(Awdl::start),
            clipboard: from_pc.clone(),
        });
        session.spawn(host);

        // The main thread runs the run loop (CoreGraphics' display changes are delivered on it)
        // and watches the pointer's shape.
        let mut last: Option<(cursor::Shape, u32)> = None;
        let mut last_poll = Instant::now();
        let mut last_layout = Instant::now() - Duration::from_secs(1);
        loop {
            CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.008, false);
            // The Mac's keyboard layout, for typing the PC's symbols (the input source APIs
            // only work on the main thread).
            if let Some(pc) = pc_keyboard
                && last_layout.elapsed() > Duration::from_millis(500)
            {
                last_layout = Instant::now();
                let id = layout::current_id();
                if id.is_some() && id != injector.mac_layout() {
                    injector.set_mac_layout(layout::current(injector.keyboard_type()));
                    eprintln!("keyboard: the PC's {} layout, typed on {}", pc.name, id.unwrap_or_default());
                }
            }
            clipboard.poll(session.streaming(), |text| session.send_clipboard(text));
            if !cursor_shapes.load(Ordering::Relaxed) {
                continue;
            }
            let streaming = session.streaming();
            let every = if streaming { Duration::from_millis(16) } else { Duration::from_millis(250) };
            if last_poll.elapsed() < every {
                continue;
            }
            last_poll = Instant::now();
            let scale_bits = cursor_scale.load(Ordering::Relaxed);
            if let Some(shape) = cursor::current(f32::from_bits(scale_bits) as f64) {
                let same = last.as_ref().is_some_and(|(s, b)| *s == shape && *b == scale_bits);
                if !same {
                    session.set_cursor(&shape.rgba, shape.width, shape.height, shape.hot_x, shape.hot_y);
                    last = Some((shape, scale_bits));
                }
            }
        }
    }
}
