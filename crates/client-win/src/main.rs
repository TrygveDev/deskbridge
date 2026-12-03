//! macbridge for Windows: your Mac on this PC's monitor, in a window or fullscreen, with this
//! PC's keyboard, mouse and headset, over Tailscale with as little delay as possible.
//!
//!     macbridge [--host NAME] [--fullscreen] [--stats]

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("The macbridge viewer runs on Windows.");
}

#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod decoder;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod net;
#[cfg(windows)]
mod present;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod state;
#[cfg(windows)]
mod tailscale;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod winutil;

#[cfg(windows)]
fn main() {
    app::main();
}

#[cfg(windows)]
mod app {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use futures::StreamExt;
    use gpui::prelude::FluentBuilder;
    use gpui::{
        App, AppContext, Application, Bounds, Context, FocusHandle, Focusable, FontWeight, InteractiveElement,
        IntoElement, KeyDownEvent, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement, Styled,
        TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, canvas, div, point, px, rgb,
        rgba, size,
    };
    use proto::{Arrangement, Codec, Mode};
    use windows::Win32::Foundation::HWND;

    use crate::net::{self, Command, Target};
    use crate::settings::{BITRATES, Settings};
    use crate::state::{Counters, Path, Phase, Shared, Status};
    use crate::tailscale::Peer;
    use crate::{audio, input, present, ui, winutil};

    /// While streaming, the controls come up when the pointer rests on the window's bottom edge
    /// this long (a moving pointer belongs to the Mac), and stay while it's over them.
    const EDGE_DWELL: Duration = Duration::from_millis(300);
    const EDGE_BAND: f32 = 3.0;
    const REVEAL_LINGER: Duration = Duration::from_millis(1200);
    /// Shown for a moment when the stream starts, so you know they're there.
    const REVEAL_ON_START: Duration = Duration::from_secs(3);
    /// How often the pointer is looked at (hover, idle).
    const TICK: Duration = Duration::from_millis(30);
    /// The stats overlay's numbers change this often (readable).
    const NUMBERS_EVERY: Duration = Duration::from_millis(500);
    /// How far the controls slide down to be out of view.
    const BAR_TRAVEL: f32 = 76.0;

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Menu {
        /// Resolution and frame rate on the Mac.
        Mode,
        /// Bitrate and codec.
        Quality,
        /// Which Mac, and the window.
        Settings,
    }

    #[derive(Clone, Default)]
    struct Numbers {
        fps: f32,
        latency_ms: Option<f32>,
        mbps: f32,
        decode_ms: f32,
        lost: u64,
        recovered: u64,
        sound_ms: f32,
        sound_gaps: u64,
    }

    /// Counter totals at a moment, to take rates from.
    #[derive(Clone, Copy)]
    struct Snapshot {
        at: Instant,
        presented: u64,
        bytes: u64,
        latency_us: u64,
        latency_n: u64,
        decode_us: u64,
        frames_in: u64,
    }

    impl Snapshot {
        fn take(c: &Counters) -> Snapshot {
            let l = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
            Snapshot {
                at: Instant::now(),
                presented: l(&c.presented),
                bytes: l(&c.bytes),
                latency_us: l(&c.latency_us),
                latency_n: l(&c.latency_n),
                decode_us: l(&c.decode_us),
                frames_in: l(&c.frames_in),
            }
        }
    }

    struct Viewer {
        shared: Arc<Shared>,
        commands: Sender<Command>,
        settings: Settings,
        focus: FocusHandle,
        hwnd: Option<HWND>,
        menu: Option<Menu>,
        /// Pointer in client pixels while over the window.
        cursor: Option<(i32, i32)>,
        /// The controls show until then (bottom edge, shortcut, stream start).
        reveal_until: Option<Instant>,
        /// Since when the pointer rests on the bottom edge.
        edge_since: Option<Instant>,
        was_streaming: bool,
        controls_visible: bool,
        bar: ui::Spring,
        bar_moving: bool,
        bar_at: Instant,
        animate: bool,
        /// The pill (and menu, while open) in logical pixels, from layout.
        pill_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        grip_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
        numbers: Numbers,
        snapshot: Snapshot,
        /// The status as last drawn (redraw when it changes).
        seen: Option<(Phase, Path, Option<Mode>, usize)>,
        peers: Vec<Peer>,
    }

    impl Focusable for Viewer {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus.clone()
        }
    }

    impl Viewer {
        fn streaming(&self) -> bool {
            self.shared.status.lock().unwrap().phase == Phase::Streaming
        }

        fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let now = Instant::now();
            let mut changed = false;
            let streaming = self.streaming();

            // Shortcuts caught by the keyboard hook (Ctrl+Alt+Shift+F / S / M).
            let keys = input::take_hotkeys();
            if keys & input::HOTKEY_FULLSCREEN != 0 {
                window.toggle_fullscreen();
            }
            if keys & input::HOTKEY_STATS != 0 {
                self.toggle_stats(cx);
            }
            if keys & input::HOTKEY_CONTROLS != 0 {
                if self.controls_visible {
                    self.reveal_until = None;
                    self.menu = None;
                } else {
                    self.reveal_until = Some(now + Duration::from_secs(5));
                }
            }

            let cursor = self.hwnd.and_then(winutil::cursor_in_client);
            self.cursor = cursor;
            let scale = window.scale_factor();
            let over_pill = cursor.is_some_and(|(x, y)| {
                self.pill_bounds.get().is_some_and(|b| b.contains(&point(px(x as f32 / scale), px(y as f32 / scale))))
            });
            if streaming && !self.was_streaming {
                self.reveal_until = Some(now + REVEAL_ON_START);
            }
            self.was_streaming = streaming;
            let height = f32::from(window.viewport_size().height) * scale;
            if cursor.is_some_and(|(_, y)| y as f32 >= height - EDGE_BAND) {
                let since = *self.edge_since.get_or_insert(now);
                if now.duration_since(since) >= EDGE_DWELL {
                    self.reveal_until = Some(now + REVEAL_LINGER);
                }
            } else {
                self.edge_since = None;
            }
            if over_pill && self.controls_visible {
                self.reveal_until = Some(now + REVEAL_LINGER);
            }
            let visible = !streaming || self.menu.is_some() || self.reveal_until.is_some_and(|t| now < t);
            if visible != self.controls_visible {
                self.controls_visible = visible;
                changed = true;
            }

            // The mouse and keyboard go to the Mac while streaming, except over the controls.
            winutil::set_forwarding(streaming && self.menu.is_none());
            input::set_capture_keys(streaming);
            let to_px = |b: Bounds<Pixels>| {
                let f = |v: Pixels| (f32::from(v) * scale).round() as i32;
                (f(b.origin.x), f(b.origin.y), f(b.origin.x + b.size.width), f(b.origin.y + b.size.height))
            };
            winutil::set_controls_rect(if visible { self.pill_bounds.get().map(to_px) } else { None });
            winutil::set_grip_rect(if visible && !window.is_fullscreen() { self.grip_bounds.get().map(to_px) } else { None });

            if self.settings.stats && now.duration_since(self.snapshot.at) >= NUMBERS_EVERY {
                self.read_numbers();
                changed = true;
            }
            let s = self.shared.status.lock().unwrap();
            let seen = Some((s.phase.clone(), s.path.clone(), s.mode, s.modes.len()));
            drop(s);
            if seen != self.seen {
                self.seen = seen;
                changed = true;
            }
            if changed {
                cx.notify();
            }
        }

        fn read_numbers(&mut self) {
            let c = &self.shared.counters;
            let now = Snapshot::take(c);
            let then = self.snapshot;
            let secs = now.at.duration_since(then.at).as_secs_f32().max(1e-3);
            let latency_n = now.latency_n - then.latency_n;
            let frames = now.frames_in - then.frames_in;
            self.numbers = Numbers {
                fps: (now.presented - then.presented) as f32 / secs,
                latency_ms: (latency_n > 0).then(|| (now.latency_us - then.latency_us) as f32 / latency_n as f32 / 1000.0),
                mbps: (now.bytes - then.bytes) as f32 * 8.0 / secs / 1e6,
                decode_ms: if frames > 0 { (now.decode_us - then.decode_us) as f32 / frames as f32 / 1000.0 } else { 0.0 },
                lost: c.lost.load(Ordering::Relaxed),
                recovered: c.recovered.load(Ordering::Relaxed),
                sound_ms: c.audio_level_us.load(Ordering::Relaxed) as f32 / 1000.0,
                sound_gaps: c.audio_underruns.load(Ordering::Relaxed),
            };
            self.snapshot = now;
        }

        fn toggle_menu(&mut self, m: Menu, cx: &mut Context<Self>) {
            self.menu = if self.menu == Some(m) { None } else { Some(m) };
            if self.menu == Some(Menu::Settings) {
                self.peers = self.shared.peers.lock().unwrap().clone();
            }
            cx.notify();
        }

        fn pick_mode(&mut self, m: Mode, cx: &mut Context<Self>) {
            let _ = self.commands.send(Command::SetMode(m));
            self.settings.set_mode(m);
            self.settings.save();
            self.menu = None;
            cx.notify();
        }

        fn pick_arrangement(&mut self, a: Arrangement, cx: &mut Context<Self>) {
            let _ = self.commands.send(Command::SetArrangement(a));
            self.settings.arrangement = a as u8;
            self.settings.save();
            cx.notify();
        }

        fn pick_bitrate(&mut self, mbps: u32, cx: &mut Context<Self>) {
            let _ = self.commands.send(Command::SetBitrate(mbps * 1000));
            self.settings.bitrate_mbps = mbps;
            self.settings.save();
            cx.notify();
        }

        fn pick_codec(&mut self, codec: Codec, cx: &mut Context<Self>) {
            if codec != self.settings.codec() {
                let _ = self.commands.send(Command::SetCodec(codec));
                self.settings.hevc = codec == Codec::Hevc;
                self.settings.save();
            }
            cx.notify();
        }

        fn pick_host(&mut self, host: String, cx: &mut Context<Self>) {
            if host != self.settings.host {
                let _ = self.commands.send(Command::SetHost(host.clone()));
                self.settings.host = host;
                self.settings.mode = None; // another Mac, other modes
                self.settings.save();
            }
            self.menu = None;
            cx.notify();
        }

        fn toggle_stats(&mut self, cx: &mut Context<Self>) {
            self.settings.stats = !self.settings.stats;
            self.settings.save();
            self.snapshot = Snapshot::take(&self.shared.counters);
            cx.notify();
        }

        fn save_window(&mut self, window: &Window) {
            let b = window.window_bounds().get_bounds();
            self.settings.window =
                Some([f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)]);
            self.settings.save();
        }

        fn mode_menu(&self, room: Pixels, status: &Status, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
            let mut menu = ui::panel("mode-menu", 270., room);
            if status.modes.is_empty() {
                return menu.child(ui::header("RESOLUTION ON THE MAC")).child(ui::note("Connect to your Mac to see its modes."));
            }
            let sized = status.mode.is_none_or(|m| m.extended);
            menu = menu.child(ui::header("THE MAC'S SCREEN"));
            for (i, a) in Arrangement::ALL.into_iter().enumerate() {
                let (text, detail) = match a {
                    Arrangement::Mirror => ("Mirror", "The Mac's screen shows the same"),
                    Arrangement::Extend => ("Extend", "A second screen beside the Mac's"),
                    Arrangement::Main => ("Extend, main here", "Menu bar and Dock on this monitor"),
                };
                let checked = sized && self.settings.arrangement() == a;
                menu = menu.child(
                    ui::item(("arrangement", i), text.into(), Some(detail.into()), checked, sized)
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_arrangement(a, cx))),
                );
            }
            if !sized {
                menu = menu.child(ui::note("Pick a size for this monitor to use these."));
            }
            menu = menu.child(ui::rule());
            let groups = [
                (true, "SIZED FOR THIS MONITOR", "The Mac's desktop at this monitor's size."),
                (false, "THE MAC'S OWN SIZE", "The Mac's built-in screen as it is."),
            ];
            for (extended, title, note) in groups {
                let modes: Vec<(usize, Mode)> =
                    status.modes.iter().copied().enumerate().filter(|(_, m)| m.extended == extended).collect();
                if modes.is_empty() {
                    continue;
                }
                if !extended {
                    menu = menu.child(ui::rule());
                }
                menu = menu.child(ui::header(title)).child(ui::note(note));
                for (i, m) in modes {
                    let detail = match (m.hidpi, m.fps) {
                        (true, _) => Some("HiDPI: sharper text, same size".to_string()),
                        (false, 240) => Some("Smoothest; needs strong Wi-Fi".to_string()),
                        _ => None,
                    };
                    let checked = status.mode == Some(m);
                    menu = menu.child(
                        ui::item(("mode", i), m.label(), detail, checked, true)
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_mode(m, cx))),
                    );
                }
            }
            menu
        }

        fn quality_menu(&self, room: Pixels, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
            let mut menu = ui::panel("quality-menu", 240., room).child(ui::header("BITRATE"));
            for (i, mbps) in BITRATES.into_iter().enumerate() {
                let detail = match mbps {
                    20 => Some("Weak Wi-Fi".to_string()),
                    60 => Some("Good for Wi-Fi 6".to_string()),
                    200 => Some("Cable or Wi-Fi 7 only".to_string()),
                    _ => None,
                };
                menu = menu.child(
                    ui::item(("bitrate", i), format!("{mbps} Mbps"), detail, self.settings.bitrate_mbps == mbps, true)
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_bitrate(mbps, cx))),
                );
            }
            menu.child(ui::rule())
                .child(ui::header("CODEC"))
                .child(
                    ui::item("hevc", "HEVC".into(), Some("Sharper at the same bitrate".into()), self.settings.hevc, true)
                        .on_click(cx.listener(|this, _, _, cx| this.pick_codec(Codec::Hevc, cx))),
                )
                .child(
                    ui::item("h264", "H.264".into(), Some("Try this if HEVC stutters".into()), !self.settings.hevc, true)
                        .on_click(cx.listener(|this, _, _, cx| this.pick_codec(Codec::H264, cx))),
                )
        }

        fn settings_menu(&self, room: Pixels, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
            let mut menu = ui::panel("settings-menu", 270., room).child(ui::header("YOUR MAC"));
            let others: Vec<&Peer> = self.peers.iter().filter(|p| !p.dns.is_empty()).collect();
            if others.is_empty() {
                menu = menu.child(ui::note("No devices found: is Tailscale running?"));
            }
            for (i, p) in others.into_iter().enumerate() {
                let host = p.host();
                let detail = format!("{}{}", p.os, if p.online { "" } else { " · offline" });
                let checked = host.eq_ignore_ascii_case(&self.settings.host);
                menu = menu.child(
                    ui::item(("peer", i), p.name.clone(), Some(detail), checked, p.online)
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_host(host.clone(), cx))),
                );
            }
            menu.child(ui::rule())
                .child(ui::header("WINDOW"))
                .child(ui::switch("start-fullscreen", "Open in fullscreen", self.settings.start_fullscreen).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.settings.start_fullscreen = !this.settings.start_fullscreen;
                        this.settings.save();
                        cx.notify();
                    }),
                ))
                .child(
                    ui::switch("stats-switch", "Show stats", self.settings.stats)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_stats(cx))),
                )
                .child(ui::rule())
                .child(ui::header("KEYBOARD"))
                .child(ui::switch("mac-keys", "⌘ next to the space bar", self.settings.mac_keys).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.settings.mac_keys = !this.settings.mac_keys;
                        input::set_mac_layout(this.settings.mac_keys);
                        this.settings.save();
                        cx.notify();
                    }),
                ))
                .child(ui::note(if self.settings.mac_keys {
                    "Alt is ⌘ and ⊞ is ⌥, where a Mac keyboard has them."
                } else {
                    "⊞ is ⌘ and Alt is ⌥."
                }))
                .child(ui::rule())
                .child(ui::header("SOUND"))
                .child(ui::switch("audio", "Play the Mac's sound here", self.settings.audio).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.settings.audio = !this.settings.audio;
                        this.audio_changed();
                        cx.notify();
                    },
                )))
                .child(ui::switch("mute-mac", "Mute the Mac's speakers", self.settings.mute_mac).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.settings.mute_mac = !this.settings.mute_mac;
                        this.audio_changed();
                        cx.notify();
                    },
                )))
                .child(ui::rule())
                .child(ui::header("CLIPBOARD"))
                .child(ui::switch("clipboard", "Share the clipboard", self.settings.clipboard).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.settings.clipboard = !this.settings.clipboard;
                        crate::clipboard::set_enabled(this.settings.clipboard);
                        this.settings.save();
                        cx.notify();
                    },
                )))
                .child(ui::note("Text copied on one side pastes on the other, while connected. Passwords stay put."))
                .child(ui::rule())
                .child(ui::header("SHORTCUTS"))
                .child(ui::note("Ctrl+Alt+Shift+F fullscreen · +M these controls · +S stats. Rest the pointer on the bottom edge for the controls."))
        }

        fn audio_changed(&mut self) {
            self.settings.save();
            self.shared.audio_on.store(self.settings.audio, Ordering::Relaxed);
            let _ = self.commands.send(Command::SetAudio { enabled: self.settings.audio, mute_mac: self.settings.mute_mac });
        }

        fn render_controls(&mut self, status: &Status, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
            let viewport = window.viewport_size();
            let room = (viewport.height - px(90.)).max(px(160.));
            let menu = match self.menu {
                Some(Menu::Mode) => Some(self.mode_menu(room, status, cx)),
                Some(Menu::Quality) => Some(self.quality_menu(room, cx)),
                Some(Menu::Settings) => Some(self.settings_menu(room, cx)),
                None => None,
            };

            // Slide in from below and back out, on a spring; settled, no more frames.
            let target = if self.controls_visible { 0.0 } else { 1.0 };
            let now = Instant::now();
            let dt = if self.bar_moving { now.duration_since(self.bar_at).as_secs_f32() } else { 0.0 };
            self.bar_at = now;
            if self.animate {
                self.bar_moving = self.bar.step(target, dt);
                if self.bar_moving {
                    window.request_animation_frame();
                }
            } else {
                self.bar.snap(target);
            }
            let slide = self.bar.pos;

            let (dot, link) = match (&status.phase, &status.path) {
                (Phase::Streaming, Path::Relay(r)) => (ui::AMBER, format!("relay {r}")),
                (Phase::Streaming, _) => (ui::GREEN, String::new()),
                (Phase::Connecting, _) => (ui::AMBER, String::new()),
                _ => (ui::RED, String::new()),
            };
            let rtt = status.rtt_ms.filter(|_| status.phase == Phase::Streaming).map(|r| format!("{r:.0} ms"));
            let host = if status.host.is_empty() { "No Mac".to_string() } else { status.host.clone() };
            let connection = div()
                .id("connection")
                .h(px(24.))
                .px(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(7.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(0xffffff26)))
                .text_size(px(12.))
                .text_color(rgba(0xffffffcc))
                .child(ui::dot(dot))
                .child(host)
                .children(rtt.map(|r| div().text_color(rgba(0xffffff80)).child(r)))
                .when(!link.is_empty(), |d| d.child(div().text_color(rgb(ui::AMBER)).child(link)))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Settings, cx)));

            let mode_text = status.mode.map(|m| m.label()).unwrap_or_else(|| "Mode".into());
            let quality_text = format!("{} Mbps · {}", self.settings.bitrate_mbps, self.settings.codec().name());
            let stats = self.settings.stats;
            let fullscreen = window.is_fullscreen();
            let pill_bounds = self.pill_bounds.clone();
            let grip_bounds = self.grip_bounds.clone();
            let grip = div()
                .id("grip")
                .relative()
                .w(px(16.))
                .h(px(24.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .font_family(ui::ICON_FONT)
                .text_size(px(12.))
                .text_color(rgba(0xffffff59))
                .child(ui::ICON_GRIP)
                .child(canvas(move |b, _, _| grip_bounds.set(Some(b)), |_, _, _, _| {}).absolute().size_full());

            let pill = div()
                .id("pill")
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(10.))
                .bg(rgba(0x000000b8))
                .border_1()
                .border_color(rgba(0xffffff1a))
                .when(!fullscreen, |d| d.child(grip))
                .child(connection)
                .child(ui::divider())
                .child(
                    ui::menu_button("mode", mode_text, self.menu == Some(Menu::Mode))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Mode, cx))),
                )
                .child(
                    ui::menu_button("quality", quality_text, self.menu == Some(Menu::Quality))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Quality, cx))),
                )
                .child(
                    ui::chip("stats", "STATS", if stats { "ON".into() } else { "OFF".into() }, stats, 84.)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_stats(cx))),
                )
                .child(ui::divider())
                .child(
                    ui::icon_button("settings", ui::ICON_SETTINGS)
                        .when(self.menu == Some(Menu::Settings), |d| d.bg(rgba(0xffffff26)))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Settings, cx))),
                )
                .child(
                    ui::icon_button("minimize", ui::ICON_MINIMIZE)
                        .on_click(cx.listener(|_, _, window, _| window.minimize_window())),
                )
                .child(
                    ui::icon_button("fullscreen", if fullscreen { ui::ICON_EXIT_FULLSCREEN } else { ui::ICON_FULLSCREEN })
                        .on_click(cx.listener(|_, _, window, _| window.toggle_fullscreen())),
                )
                .child(ui::icon_button("close", ui::ICON_CLOSE).on_click(cx.listener(|this, _, window, cx| {
                    this.save_window(window);
                    cx.quit();
                })));

            div()
                .absolute()
                .bottom(px(14.0 - BAR_TRAVEL * slide))
                .opacity((1.0 - 0.6 * slide).clamp(0.0, 1.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("controls")
                        .relative()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.))
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            if this.menu.take().is_some() {
                                cx.notify();
                            }
                        }))
                        .child(canvas(move |b, _, _| pill_bounds.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
                        .children(menu)
                        .child(pill),
                )
        }

        fn render_stats(&self, status: &Status) -> gpui::Div {
            let n = &self.numbers;
            let line = |label: &str, value: String| {
                div()
                    .flex()
                    .justify_between()
                    .gap(px(16.))
                    .child(div().text_color(rgba(0xffffff99)).child(label.to_string()))
                    .child(div().text_color(rgb(0xffffff)).child(value))
            };
            let path = match &status.path {
                Path::Direct => "Tailscale, direct".to_string(),
                Path::Relay(r) => format!("Tailscale relay ({r})!"),
                Path::Local => "Local".to_string(),
                Path::Unknown => "…".to_string(),
            };
            div()
                .absolute()
                .top(px(12.))
                .left(px(12.))
                .w(px(200.))
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .rounded(px(8.))
                .bg(rgba(0x000000b0))
                .text_size(px(12.))
                .child(line("Frame rate", format!("{:.0} fps", n.fps)))
                .child(line("Latency", n.latency_ms.map(|l| format!("{l:.1} ms")).unwrap_or("…".into())))
                .child(line("Round trip", status.rtt_ms.map(|r| format!("{r:.1} ms")).unwrap_or("…".into())))
                .child(line("Decode", format!("{:.2} ms", n.decode_ms)))
                .child(line("Bitrate", format!("{:.1} Mbps", n.mbps)))
                .child(line("Lost / repaired", format!("{} / {}", n.lost, n.recovered)))
                .child(line(
                    "Sound buffer",
                    if self.settings.audio { format!("{:.1} ms · {} gaps", n.sound_ms, n.sound_gaps) } else { "off".into() },
                ))
                .child(line("Path", path))
        }
    }

    impl Render for Viewer {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let status = self.shared.status();
            let streaming = status.phase == Phase::Streaming;
            let message = match &status.phase {
                Phase::Streaming => None,
                Phase::Connecting => Some((
                    format!("Connecting to {}…", status.host),
                    "Start macbridge-host on the Mac if it isn't running.".to_string(),
                )),
                Phase::Ended(why) => Some((why.clone(), "Reconnecting…".to_string())),
                Phase::Failed(why) => Some((why.clone(), String::new())),
            };
            let controls = self.render_controls(&status, window, cx);
            div()
                .id("root")
                .track_focus(&self.focus)
                .relative()
                .size_full()
                .when(!streaming, |d| d.bg(rgb(0x000000)))
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    // While streaming, keys go to the Mac (the hook takes them before this).
                    match e.keystroke.key.as_str() {
                        "f11" => window.toggle_fullscreen(),
                        "escape" if this.menu.is_some() => {
                            this.menu = None;
                            cx.notify();
                        }
                        "escape" if window.is_fullscreen() => window.toggle_fullscreen(),
                        _ => {}
                    }
                }))
                .children(message.map(|(title, detail)| {
                    div()
                        .absolute()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .child(div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).text_color(rgba(0xffffffcc)).child(SharedString::from(title)))
                        .child(div().text_size(px(12.)).text_color(rgba(0xffffff66)).child(SharedString::from(detail)))
                }))
                .when(streaming && self.settings.stats, |d| d.child(self.render_stats(&status)))
                .child(controls)
        }
    }

    struct Args {
        host: Option<String>,
        fullscreen: bool,
        stats: bool,
        stats_log: bool,
    }

    fn parse_args() -> Args {
        let mut a = Args { host: None, fullscreen: false, stats: false, stats_log: false };
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--host" => a.host = it.next(),
                "--fullscreen" => a.fullscreen = true,
                "--stats" => a.stats = true,
                // A line of numbers a second on stderr, for measuring.
                "--stats-log" => a.stats_log = true,
                other => eprintln!("ignoring unknown argument {other}"),
            }
        }
        a
    }

    /// Once a second on stderr: frames in and shown, latency (capture on the Mac to shown here:
    /// average and worst; and to the whole frame here), decode time, round trip, bitrate, and
    /// what was lost, repaired, dropped and asked for again.
    fn spawn_stats_log(shared: Arc<Shared>) {
        std::thread::spawn(move || {
            let c = &shared.counters;
            let l = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
            let take = || {
                [
                    &c.frames_in, &c.presented, &c.latency_us, &c.latency_n, &c.arrive_us, &c.arrive_n,
                    &c.decode_us, &c.bytes, &c.lost, &c.recovered, &c.dropped, &c.keyframe_requests,
                ]
                .map(l)
            };
            let mut last = take();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = take();
                let d: Vec<u64> = now.iter().zip(last).map(|(a, b)| a.saturating_sub(b)).collect();
                last = now;
                let max = c.latency_max_us.swap(0, Ordering::Relaxed);
                let avg = |sum: u64, n: u64| if n > 0 { sum as f64 / n as f64 / 1000.0 } else { f64::NAN };
                let rtt = shared.status.lock().unwrap().rtt_ms.unwrap_or(f32::NAN);
                eprintln!(
                    "stats: in {} shown {} | latency {:.1} max {:.1} | arrive {:.1} | decode {:.2} | rtt {:.1} | {:.1} Mbps | lost {} repaired {} dropped {} keyreq {}",
                    d[0], d[1], avg(d[2], d[3]), max as f64 / 1000.0, avg(d[4], d[5]), avg(d[6], d[0]), rtt,
                    d[7] as f64 * 8.0 / 1e6, d[8], d[9], d[10], d[11]
                );
            }
        });
    }

    pub fn main() {
        let args = parse_args();
        let mut settings = Settings::load();
        if let Some(h) = args.host {
            settings.host = h;
            settings.save();
        }
        settings.stats |= args.stats;

        let (waker, mut woken) = futures::channel::mpsc::unbounded::<()>();
        let shared = Arc::new(Shared {
            waker,
            hwnd: OnceLock::new(),
            status: Mutex::new(Status {
                phase: Phase::Connecting,
                host: settings.host.clone(),
                codec: settings.codec(),
                bitrate_kbps: settings.bitrate_mbps * 1000,
                mode: settings.mode(),
                modes: Vec::new(),
                path: Path::Unknown,
                rtt_ms: None,
            }),
            counters: Counters::default(),
            clock: OnceLock::new(),
            offset_us: AtomicI64::new(i64::MIN),
            peers: Mutex::new(Vec::new()),
            host_ip: Mutex::new(None),
            jitter: Mutex::new(proto::audio::Jitter::new()),
            audio_on: AtomicBool::new(settings.audio),
        });
        audio::spawn(shared.clone());
        if args.stats_log {
            spawn_stats_log(shared.clone());
        }
        input::set_mac_layout(settings.mac_keys);
        let jobs = present::spawn(shared.clone());
        let commands = net::spawn(
            shared.clone(),
            Target {
                host: settings.host.clone(),
                codec: settings.codec(),
                bitrate_kbps: settings.bitrate_mbps * 1000,
                fec_percent: 10,
                mode: settings.mode(),
                arrangement: settings.arrangement(),
                audio: settings.audio,
                mute_mac: settings.mute_mac,
            },
            jobs,
        );
        crate::clipboard::start(commands.clone(), settings.clipboard);
        let start_fullscreen = args.fullscreen || settings.start_fullscreen;

        Application::new().run(move |cx: &mut App| {
            let saved = settings
                .window
                .map(|[x, y, w, h]| Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) });
            let bounds = saved
                .filter(|b| cx.displays().iter().any(|d| d.bounds().intersects(b)))
                .unwrap_or_else(|| Bounds::centered(None, size(px(1280.), px(720.)), cx));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("macbridge".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_min_size: Some(size(px(480.), px(270.))),
                window_background: WindowBackgroundAppearance::Opaque,
                app_id: Some("macbridge".into()),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let hwnd = winutil::hwnd(window);
                if let Some(h) = hwnd {
                    winutil::install(h);
                    let _ = shared.hwnd.set(h.0 as isize);
                    let s = shared.clone();
                    input::start(h, Box::new(move || s.wake()));
                }
                let view = cx.new(|cx| {
                    // Redraw when another thread has news.
                    cx.spawn(async move |this, cx| {
                        while woken.next().await.is_some() {
                            if this.update(cx, |_: &mut Viewer, cx| cx.notify()).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    // The pointer, for the auto-hiding controls.
                    cx.spawn_in(window, async move |this, cx| {
                        loop {
                            cx.background_executor().timer(TICK).await;
                            if this.update_in(cx, |this, window, cx| this.tick(window, cx)).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    let focus = cx.focus_handle();
                    window.focus(&focus);
                    if start_fullscreen {
                        window.toggle_fullscreen();
                    }
                    let snapshot = Snapshot::take(&shared.counters);
                    Viewer {
                        shared: shared.clone(),
                        commands: commands.clone(),
                        settings: settings.clone(),
                        focus,
                        hwnd,
                        menu: None,
                        cursor: None,
                        reveal_until: None,
                        edge_since: None,
                        was_streaming: false,
                        controls_visible: true,
                        bar: ui::Spring::at(0.0),
                        bar_moving: false,
                        bar_at: Instant::now(),
                        animate: winutil::animations_enabled(),
                        pill_bounds: Rc::new(Cell::new(None)),
                        grip_bounds: Rc::new(Cell::new(None)),
                        numbers: Numbers::default(),
                        snapshot,
                        seen: None,
                        peers: Vec::new(),
                    }
                });
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    let _ = weak.update(cx, |v, _| v.save_window(window));
                    true
                });
                view
            })
            .expect("open window");
            cx.on_window_closed(|cx| cx.quit()).detach();
            cx.activate(true);
        });
    }
}
