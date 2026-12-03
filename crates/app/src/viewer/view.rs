//! The viewer window: another computer's screen in a window or fullscreen, with this
//! computer's keyboard, mouse and sound, as little delayed as possible.
//!
//!     deskbridge --view NAME [--fullscreen] [--stats] [--stats-log]
//!
//! It runs as a process of its own, one per connection, started by the app's home window.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Application, Bounds, Context, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, KeyUpEvent, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, ScrollDelta, ScrollWheelEvent, SharedString, StatefulInteractiveElement, Styled,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, canvas, div, point, px, rgb, rgba,
    size,
};
use proto::keys::{self, hid};
use proto::wire::{BUTTON_BACK, BUTTON_FORWARD, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};
use proto::{Arrangement, Codec, InputEvent, Mode, Os};

use super::input;
use super::net::{self, Command, Target};
use super::state::{Counters, Path, Phase, Shared, Status};
use crate::platform::{self, Native};
use crate::settings::{BITRATES, Settings};
use crate::ui;

/// While streaming, the controls come up when the pointer rests on the window's bottom edge
/// this long (a moving pointer belongs to the other computer), and stay while it's over them.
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
    /// Resolution and frame rate over there.
    Mode,
    /// Bitrate and codec.
    Quality,
    /// Keyboard, sound, clipboard, the window.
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
    native: Native,
    menu: Option<Menu>,
    /// The pointer in window pixels while over the window (natively, or from gpui's events).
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
    /// Modifiers held, as gpui last said (for its events: keys from modifier changes).
    modifiers: Modifiers,
}

impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// "the Mac", "the PC", or the computer's name, for labels.
fn other(status: &Status) -> String {
    match status.host_os {
        Os::MacOs => "the Mac".into(),
        Os::Windows => "the PC".into(),
        _ if !status.host_name.is_empty() => status.host_name.clone(),
        _ => "the other computer".into(),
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

        // Shortcuts caught with the keys (Ctrl+Alt+Shift+F / S / M).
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

        let scale = window.scale_factor();
        if platform::NATIVE_INPUT {
            self.cursor = self.native.pointer();
        } else {
            // The picture's place in the window, for turning gpui's mouse positions into
            // fractions of it (natively, the presenter knows it).
            let viewport = window.viewport_size();
            let (vw, vh) = (f32::from(viewport.width) * scale, f32::from(viewport.height) * scale);
            if let Some(m) = self.shared.status.lock().unwrap().mode {
                let s = (vw / m.width.max(1) as f32).min(vh / m.height.max(1) as f32);
                let (w, h) = (m.width as f32 * s, m.height as f32 * s);
                let (x, y) = ((vw - w) / 2.0, (vh - h) / 2.0);
                input::set_video((x as i32, y as i32, (x + w) as i32, (y + h) as i32), s);
            }
        }
        let cursor = self.cursor;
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

        // The mouse and keyboard go over while streaming, except over the controls.
        self.native.set_forwarding(streaming && self.menu.is_none());
        input::set_capture_keys(streaming && self.menu.is_none());
        let to_px = |b: Bounds<Pixels>| {
            let f = |v: Pixels| (f32::from(v) * scale).round() as i32;
            (f(b.origin.x), f(b.origin.y), f(b.origin.x + b.size.width), f(b.origin.y + b.size.height))
        };
        self.native.set_controls_rect(if visible { self.pill_bounds.get().map(to_px) } else { None });
        self.native.set_grip_rect(if visible && !window.is_fullscreen() { self.grip_bounds.get().map(to_px) } else { None });

        if self.settings.stats && now.duration_since(self.snapshot.at) >= NUMBERS_EVERY {
            self.read_numbers();
            changed = true;
        }
        let s = self.shared.status.lock().unwrap();
        let seen = Some((s.phase.clone(), s.path.clone(), s.mode, s.modes.len()));
        let title = if s.host_name.is_empty() { s.host.clone() } else { s.host_name.clone() };
        drop(s);
        if seen != self.seen {
            self.seen = seen;
            window.set_window_title(&format!("{title} · Deskbridge"));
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
        cx.notify();
    }

    fn pick_mode(&mut self, m: Mode, cx: &mut Context<Self>) {
        let _ = self.commands.send(Command::SetMode(m));
        self.settings.set_mode(m);
        self.save_settings(|s, v| s.mode = v.mode);
        self.menu = None;
        cx.notify();
    }

    fn pick_arrangement(&mut self, a: Arrangement, cx: &mut Context<Self>) {
        let _ = self.commands.send(Command::SetArrangement(a));
        self.settings.arrangement = a as u8;
        self.save_settings(|s, v| s.arrangement = v.arrangement);
        cx.notify();
    }

    fn pick_bitrate(&mut self, mbps: u32, cx: &mut Context<Self>) {
        let _ = self.commands.send(Command::SetBitrate(mbps * 1000));
        self.settings.bitrate_mbps = mbps;
        self.save_settings(|s, v| s.bitrate_mbps = v.bitrate_mbps);
        cx.notify();
    }

    fn pick_codec(&mut self, codec: Codec, cx: &mut Context<Self>) {
        if codec != self.settings.codec() {
            let _ = self.commands.send(Command::SetCodec(codec));
            self.settings.hevc = codec == Codec::Hevc;
            self.save_settings(|s, v| s.hevc = v.hevc);
        }
        cx.notify();
    }

    fn toggle_stats(&mut self, cx: &mut Context<Self>) {
        self.settings.stats = !self.settings.stats;
        self.save_settings(|s, v| s.stats = v.stats);
        self.snapshot = Snapshot::take(&self.shared.counters);
        cx.notify();
    }

    /// Saves one setting: the file is shared with the app and other viewers, so read it fresh
    /// and change just that.
    fn save_settings(&self, f: impl FnOnce(&mut Settings, &Settings)) {
        let mut on_disk = Settings::load();
        f(&mut on_disk, &self.settings);
        on_disk.save();
    }

    fn save_window(&mut self, window: &Window) {
        let b = window.window_bounds().get_bounds();
        self.settings.window =
            Some([f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)]);
        self.save_settings(|s, v| s.window = v.window);
    }

    fn mode_menu(&self, room: Pixels, status: &Status, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut menu = ui::panel("mode-menu", 270., room);
        if status.modes.is_empty() {
            return menu.child(ui::header("Resolution")).child(ui::note("Connect to see the modes."));
        }
        // A Mac offers a display sized for this monitor (beside its own screen, or mirrored)
        // as well as its own screen; other computers just their screens' sizes.
        let sized_modes = status.modes.iter().any(|m| m.extended);
        if !sized_modes {
            menu = menu.child(ui::header("Resolution"));
            for (i, m) in status.modes.iter().copied().enumerate() {
                let checked = status.mode == Some(m);
                menu = menu.child(
                    ui::item(("mode", i), m.label(), None, checked, true)
                        .on_click(cx.listener(move |this, _, _, cx| this.pick_mode(m, cx))),
                );
            }
            return menu;
        }
        let sized = status.mode.is_none_or(|m| m.extended);
        menu = menu.child(ui::header("The Mac's screen"));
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
            (true, "Sized for this monitor", "The Mac's desktop at this monitor's size."),
            (false, "The Mac's own size", "The Mac's built-in screen as it is."),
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
        let mut menu = ui::panel("quality-menu", 240., room).child(ui::header("Bitrate"));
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
        // This build decodes H.264 only on Linux.
        let hevc_here = !cfg!(target_os = "linux");
        menu.child(ui::rule())
            .child(ui::header("Codec"))
            .child(
                ui::item("hevc", "HEVC".into(), Some("Sharper at the same bitrate".into()), self.settings.hevc && hevc_here, hevc_here)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_codec(Codec::Hevc, cx))),
            )
            .child(
                ui::item("h264", "H.264".into(), Some("Try this if HEVC stutters".into()), !self.settings.hevc || !hevc_here, true)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_codec(Codec::H264, cx))),
            )
    }

    fn settings_menu(&self, room: Pixels, status: &Status, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let there = other(status);
        let mac_here = Os::this() == Os::MacOs;
        let between_mac_and_pc = (status.host_os == Os::MacOs) != mac_here;
        let mut menu = ui::panel("settings-menu", 280., room)
            .child(ui::header("Window"))
            .child(ui::switch("start-fullscreen", "Open in fullscreen", self.settings.start_fullscreen).on_click(
                cx.listener(|this, _, _, cx| {
                    this.settings.start_fullscreen = !this.settings.start_fullscreen;
                    this.save_settings(|s, v| s.start_fullscreen = v.start_fullscreen);
                    cx.notify();
                }),
            ))
            .child(
                ui::switch("stats-switch", "Show stats", self.settings.stats)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_stats(cx))),
            );
        if between_mac_and_pc {
            let (label, on, off): (&'static str, &str, &str) = if mac_here {
                ("⌘ works as Ctrl", "⌘C, ⌘V and the like do what they do on a Mac.", "⌘ is the ⊞ key.")
            } else {
                ("⌘ next to the space bar", "Alt is ⌘ and ⊞ is ⌥, where a Mac keyboard has them.", "⊞ is ⌘ and Alt is ⌥.")
            };
            menu = menu
                .child(ui::rule())
                .child(ui::header("Keyboard"))
                .child(ui::switch("mac-keys", label, self.settings.mac_keys).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.mac_keys = !this.settings.mac_keys;
                    input::set_native_modifiers(this.settings.mac_keys);
                    this.save_settings(|s, v| s.mac_keys = v.mac_keys);
                    cx.notify();
                })))
                .child(ui::note(if self.settings.mac_keys { on } else { off }.to_string()));
        }
        menu.child(ui::rule())
            .child(ui::header("Sound"))
            .child(ui::switch("audio", "Play its sound here", self.settings.audio).on_click(cx.listener(|this, _, _, cx| {
                this.settings.audio = !this.settings.audio;
                this.audio_changed();
                cx.notify();
            })))
            .child(ui::switch("mute-mac", "Mute its own speakers", self.settings.mute_mac).on_click(cx.listener(
                |this, _, _, cx| {
                    this.settings.mute_mac = !this.settings.mute_mac;
                    this.audio_changed();
                    cx.notify();
                },
            )))
            .child(ui::rule())
            .child(ui::header("Clipboard"))
            .child(ui::switch("clipboard", "Share the clipboard", self.settings.clipboard).on_click(cx.listener(
                |this, _, _, cx| {
                    this.settings.clipboard = !this.settings.clipboard;
                    platform::clipboard::set_enabled(this.settings.clipboard);
                    this.save_settings(|s, v| s.clipboard = v.clipboard);
                    cx.notify();
                },
            )))
            .child(ui::note(format!("Text copied here pastes on {there}, and back. Passwords stay put.")))
            .child(ui::rule())
            .child(ui::header("Shortcuts"))
            .child(ui::note(
                "Ctrl+Alt+Shift+F fullscreen · +M these controls · +S stats. Rest the pointer on the bottom edge for the controls.",
            ))
    }

    fn audio_changed(&mut self) {
        self.save_settings(|s, v| {
            s.audio = v.audio;
            s.mute_mac = v.mute_mac;
        });
        self.shared.audio_on.store(self.settings.audio, Ordering::Relaxed);
        let _ = self.commands.send(Command::SetAudio { enabled: self.settings.audio, mute_mac: self.settings.mute_mac });
    }

    fn render_controls(&mut self, status: &Status, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let viewport = window.viewport_size();
        let room = (viewport.height - px(90.)).max(px(160.));
        // Menus rise out of the pill that opened them.
        let menu = match self.menu {
            Some(Menu::Mode) => Some(ui::appear("menu-mode", 0, self.mode_menu(room, status, cx))),
            Some(Menu::Quality) => Some(ui::appear("menu-quality", 0, self.quality_menu(room, cx))),
            Some(Menu::Settings) => Some(ui::appear("menu-settings", 0, self.settings_menu(room, status, cx))),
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
            (Phase::Connecting | Phase::Waiting, _) => (ui::AMBER, String::new()),
            _ => (ui::RED, String::new()),
        };
        let rtt = status.rtt_ms.filter(|_| status.phase == Phase::Streaming).map(|r| format!("{r:.0} ms"));
        let host = if !status.host_name.is_empty() { status.host_name.clone() } else { status.host.clone() };
        let connection = div()
            .id("connection")
            .h(px(24.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .rounded(px(5.))
            .text_size(px(12.))
            .text_color(rgba(0xffffffcc))
            .child(ui::dot(dot))
            .child(host)
            .children(rtt.map(|r| div().text_color(rgba(0xffffff80)).child(r)))
            .when(!link.is_empty(), |d| d.child(div().text_color(rgb(ui::AMBER)).child(link)));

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
            .child(ui::icon(ui::ICON_GRIP, 13.).text_color(rgba(0xffffff59)))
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
            .when(!fullscreen && platform::NATIVE_INPUT, |d| d.child(grip))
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
                ui::chip("stats", "Stats", stats, 58.)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_stats(cx))),
            )
            .child(ui::divider())
            .child(
                ui::icon_button("settings", ui::ICON_SETTINGS)
                    .when(self.menu == Some(Menu::Settings), |d| d.bg(rgba(0xffffff26)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Settings, cx))),
            )
            .child(ui::icon_button("minimize", ui::ICON_MINIMIZE).on_click(cx.listener(|_, _, window, _| window.minimize_window())))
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

    // Mouse and keys from gpui's events, where the platform doesn't take them natively.

    fn pointer_at(&mut self, position: gpui::Point<Pixels>, window: &Window) -> (i32, i32) {
        let s = window.scale_factor();
        let p = ((f32::from(position.x) * s) as i32, (f32::from(position.y) * s) as i32);
        self.cursor = Some(p);
        p
    }

    /// Whether the mouse at `p` goes over (streaming, not over the controls).
    fn forwards_at(&self, p: (i32, i32), window: &Window) -> bool {
        if platform::NATIVE_INPUT || self.menu.is_some() || !self.streaming() {
            return false;
        }
        let s = window.scale_factor();
        let over_controls = self.controls_visible
            && self.pill_bounds.get().is_some_and(|b| b.contains(&point(px(p.0 as f32 / s), px(p.1 as f32 / s))));
        !over_controls
    }

    fn on_mouse_move(&mut self, e: &MouseMoveEvent, window: &mut Window, _: &mut Context<Self>) {
        let p = self.pointer_at(e.position, window);
        if self.forwards_at(p, window)
            && let Some((x, y)) = input::to_stream(p.0, p.1)
        {
            input::mouse_move(x, y);
        }
    }

    fn on_button(&mut self, button: MouseButton, position: gpui::Point<Pixels>, down: bool, window: &mut Window) {
        let p = self.pointer_at(position, window);
        if !self.forwards_at(p, window) {
            return;
        }
        let b = match button {
            MouseButton::Left => BUTTON_LEFT,
            MouseButton::Right => BUTTON_RIGHT,
            MouseButton::Middle => BUTTON_MIDDLE,
            MouseButton::Navigate(gpui::NavigationDirection::Back) => BUTTON_BACK,
            MouseButton::Navigate(gpui::NavigationDirection::Forward) => BUTTON_FORWARD,
        };
        if let Some((x, y)) = input::to_stream(p.0, p.1) {
            input::send(InputEvent::Button { button: b, down, x, y });
        }
    }

    fn on_scroll(&mut self, e: &ScrollWheelEvent, window: &mut Window) {
        let p = self.pointer_at(e.position, window);
        if !self.forwards_at(p, window) {
            return;
        }
        // In wheel units: 120 a notch (a line, or about 40 pixels).
        let (dx, dy) = match e.delta {
            ScrollDelta::Lines(l) => (l.x * 120.0, l.y * 120.0),
            ScrollDelta::Pixels(p) => (f32::from(p.x) * 3.0, f32::from(p.y) * 3.0),
        };
        if dx != 0.0 || dy != 0.0 {
            input::send(InputEvent::Scroll { dx: dx.round() as i16, dy: dy.round() as i16 });
        }
    }

    fn on_key(&mut self, name: &str, down: bool) -> bool {
        if platform::NATIVE_INPUT {
            return false;
        }
        keys::from_name(name).is_some_and(|u| input::key(u, down))
    }

    fn on_modifiers(&mut self, m: &Modifiers) {
        if platform::NATIVE_INPUT {
            return;
        }
        let old = self.modifiers;
        let pairs = [
            (old.control, m.control, hid::LEFT_CTRL),
            (old.alt, m.alt, hid::LEFT_ALT),
            (old.shift, m.shift, hid::LEFT_SHIFT),
            (old.platform, m.platform, hid::LEFT_GUI),
        ];
        for (was, is, usage) in pairs {
            if was != is {
                input::key(usage, is);
            }
        }
        self.modifiers = *m;
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.shared.status();
        let streaming = status.phase == Phase::Streaming;
        let name = if !status.host_name.is_empty() { status.host_name.clone() } else { status.host.clone() };
        // (icon, colour, spinning, title, detail), while there's no picture.
        let message: Option<(&'static str, u32, bool, String, String)> = match &status.phase {
            Phase::Streaming => None,
            Phase::Connecting => Some((
                "cast",
                ui::ACCENT,
                true,
                format!("Connecting to {name}…"),
                "Deskbridge has to be running there, with “Allow remote control” on.".to_string(),
            )),
            Phase::Waiting => Some((
                "shield",
                ui::AMBER,
                true,
                format!("Waiting for {name} to accept…"),
                "Someone at that computer needs to click Allow.".to_string(),
            )),
            Phase::Ended(why) => Some(("refresh", ui::AMBER, true, why.clone(), "Trying again…".to_string())),
            Phase::Failed(why) => Some(("x-circle", ui::RED, false, why.clone(), String::new())),
        };
        let controls = self.render_controls(&status, window, cx);
        let video = if streaming { platform::video_element(&self.shared) } else { None };
        div()
            .id("root")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .when(!streaming, |d| d.bg(rgb(0x000000)))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.on_key(&e.keystroke.key, true) {
                    cx.stop_propagation();
                    return;
                }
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
            .on_key_up(cx.listener(|this, e: &KeyUpEvent, _, cx| {
                if this.on_key(&e.keystroke.key, false) {
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(cx.listener(|this, e: &ModifiersChangedEvent, _, _| this.on_modifiers(&e.modifiers)))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, window, _| this.on_button(e.button, e.position, true, window)))
            .capture_any_mouse_up(cx.listener(|this, e: &MouseUpEvent, window, _| this.on_button(e.button, e.position, false, window)))
            .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, window, _| this.on_scroll(e, window)))
            .children(video.map(|v| div().absolute().size_full().child(v)))
            .children(message.map(|(icon, colour, busy, title, detail)| {
                let phase_key = format!("phase-{icon}");
                div().absolute().size_full().flex().items_center().justify_center().child(ui::appear(
                    SharedString::from(phase_key),
                    0,
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .child(ui::logo(64.))
                        .child(
                            div()
                                .mt(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(if busy {
                                    ui::spinner("phase-spin", 16., colour).into_any_element()
                                } else {
                                    ui::icon(icon, 16.).text_color(rgb(colour)).into_any_element()
                                })
                                .child(
                                    div()
                                        .text_size(px(16.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgba(0xffffffdd))
                                        .child(SharedString::from(title)),
                                ),
                        )
                        .child(div().text_size(px(12.5)).text_color(rgba(0xffffff70)).child(SharedString::from(detail))),
                ))
            }))
            .when(streaming && self.settings.stats, |d| d.child(self.render_stats(&status)))
            .child(controls)
    }
}

/// What the viewer was started with.
pub struct Args {
    pub host: String,
    pub fullscreen: bool,
    pub stats: bool,
    pub stats_log: bool,
}

/// Once a second on stderr: frames in and shown, latency (capture over there to shown here:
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

/// Runs a viewer window for `args.host` until it's closed.
pub fn run(args: Args) {
    let mut settings = Settings::load();
    if args.host != settings.host {
        // Another computer: its own modes.
        settings.host = args.host.clone();
        settings.mode = None;
        let mut on_disk = Settings::load();
        on_disk.host = settings.host.clone();
        on_disk.mode = None;
        on_disk.save();
    }
    settings.stats |= args.stats;
    if cfg!(target_os = "linux") {
        settings.hevc = false; // decoded with OpenH264 here
    }

    let (waker, mut woken) = futures::channel::mpsc::unbounded::<()>();
    let shared = Arc::new(Shared {
        waker,
        window: OnceLock::new(),
        status: Mutex::new(Status {
            phase: Phase::Connecting,
            host: settings.host.clone(),
            host_name: String::new(),
            host_os: Os::Other,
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
    let wake = shared.clone();
    input::init(Box::new(move || wake.wake()));
    input::set_native_modifiers(settings.mac_keys);
    platform::audio_spawn(shared.clone());
    if args.stats_log {
        spawn_stats_log(shared.clone());
    }
    let jobs = platform::video_spawn(shared.clone());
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
            name: crate::tailscale::this_device_name(),
        },
        jobs,
    );
    platform::clipboard::start(commands.clone(), settings.clipboard);
    let start_fullscreen = args.fullscreen || settings.start_fullscreen;

    ui::set_reduce_motion(!platform::animations_enabled());
    Application::new().with_assets(ui::Assets).run(move |cx: &mut App| {
        let saved = settings.window.map(|[x, y, w, h]| Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) });
        let bounds = saved
            .filter(|b| cx.displays().iter().any(|d| d.bounds().intersects(b)))
            .unwrap_or_else(|| Bounds::centered(None, size(px(1280.), px(720.)), cx));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("{} · Deskbridge", settings.host).into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            window_min_size: Some(size(px(480.), px(270.))),
            window_background: WindowBackgroundAppearance::Opaque,
            app_id: Some("deskbridge".into()),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            let native = platform::attach(window, &shared);
            // On Linux the clipboard is gpui's, watched from its foreground thread.
            #[cfg(target_os = "linux")]
            platform::clipboard::attach(cx);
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
                    native,
                    menu: None,
                    cursor: None,
                    reveal_until: None,
                    edge_since: None,
                    was_streaming: false,
                    controls_visible: true,
                    bar: ui::Spring::at(0.0),
                    bar_moving: false,
                    bar_at: Instant::now(),
                    animate: platform::animations_enabled(),
                    pill_bounds: Rc::new(Cell::new(None)),
                    grip_bounds: Rc::new(Cell::new(None)),
                    numbers: Numbers::default(),
                    snapshot,
                    seen: None,
                    modifiers: Modifiers::default(),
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
