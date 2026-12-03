//! The viewer's keyboard and mouse, injected with `SendInput`.
//!
//! Keys go as scan codes (where the key is, not what it types: this PC's layout makes the
//! characters), the mouse as absolute positions on the monitor being shared. Windows won't let
//! an ordinary app inject into elevated windows (UIPI) or onto the secure desktop (UAC
//! prompts, the lock screen, Ctrl+Alt+Del).
//!
//! `DESKBRIDGE_DRY_INPUT=1` logs the events instead of injecting them (testing on a PC that's
//! in use).

use std::sync::Mutex;
use std::time::Instant;

use proto::InputEvent;
use proto::keys::{self, hid};
use proto::wire::{BUTTON_BACK, BUTTON_FORWARD, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, XBUTTON1, XBUTTON2,
};

/// A rectangle on the virtual desktop, in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// How a key is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stroke {
    /// A scan code (set 1), with the extended-key flag for the 0xE0 ones.
    Scan { code: u16, extended: bool },
    /// A virtual key: Pause and Num Lock, which share scan code 0x45 and which Windows tells
    /// apart only by the prefix a keyboard sends (E1 for Pause), not by a flag `SendInput` has.
    Virtual { vk: u16, extended: bool },
}

/// The key with this HID usage, as `SendInput` wants it.
pub fn stroke(usage: u16) -> Option<Stroke> {
    match usage {
        hid::PAUSE => Some(Stroke::Virtual { vk: VK_PAUSE.0, extended: false }),
        hid::NUM_LOCK => Some(Stroke::Virtual { vk: VK_NUMLOCK.0, extended: true }),
        _ => {
            let sc = keys::to_windows_scancode(usage)?;
            Some(Stroke::Scan { code: sc & 0xFF, extended: sc & 0xFF00 == 0xE000 })
        }
    }
}

/// A position on the picture (0..=65535 each way) to a pixel of the monitor.
pub fn picture_to_screen(x: u16, y: u16, monitor: Rect) -> (i32, i32) {
    let along = |v: u16, len: i32| ((v as i64 * len.max(1) as i64) >> 16) as i32;
    (monitor.left + along(x, monitor.width), monitor.top + along(y, monitor.height))
}

/// A pixel to `SendInput`'s absolute coordinates across the virtual desktop (0..=65535): just
/// short of the middle of the pixel, so it lands on it whether Windows rounds or truncates.
pub fn screen_to_absolute(px: i32, py: i32, desktop: Rect) -> (i32, i32) {
    let norm = |p: i32, origin: i32, len: i32| {
        let len = len.max(1) as i64;
        let p = (p - origin).clamp(0, len as i32 - 1) as i64;
        (((2 * p + 1) * 65536 - 1) / (2 * len)).clamp(0, 65535) as i32
    };
    (norm(px, desktop.left, desktop.width), norm(py, desktop.top, desktop.height))
}

/// A wire button: its down and up flags, and the X button number for the side buttons.
fn button(b: u8) -> Option<(MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS, u32)> {
    Some(match b {
        BUTTON_LEFT => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        BUTTON_RIGHT => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        BUTTON_MIDDLE => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        BUTTON_BACK => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1 as u32),
        BUTTON_FORWARD => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON2 as u32),
        _ => return None,
    })
}

fn key_input(s: Stroke, down: bool) -> INPUT {
    let up = if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
    let ext = |e: bool| if e { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let ki = match s {
        Stroke::Scan { code, extended } => {
            KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: code, dwFlags: KEYEVENTF_SCANCODE | ext(extended) | up, ..Default::default() }
        }
        Stroke::Virtual { vk, extended } => {
            KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: ext(extended) | up, ..Default::default() }
        }
    };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, ..Default::default() } },
    }
}

/// The whole virtual desktop (every monitor), in physical pixels.
fn virtual_desktop() -> Rect {
    unsafe {
        Rect {
            left: GetSystemMetrics(SM_XVIRTUALSCREEN),
            top: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

struct State {
    /// The monitor being shared.
    monitor: Rect,
    /// Keys held down (HID usages) and buttons (bit per wire number), to let go of.
    keys: Vec<u16>,
    buttons: u8,
    /// Dry run: pointer moves since the last line about them.
    moves: u32,
    moves_logged: Instant,
}

pub struct Injector {
    dry: bool,
    state: Mutex<State>,
}

/// Whether `DESKBRIDGE_DRY_INPUT` asks for a dry run.
pub fn dry_run() -> bool {
    std::env::var("DESKBRIDGE_DRY_INPUT").is_ok_and(|v| !v.is_empty() && v != "0")
}

impl Injector {
    pub fn new() -> Injector {
        let dry = dry_run();
        if dry {
            eprintln!("input: dry run (DESKBRIDGE_DRY_INPUT): logged, not injected");
        }
        Injector {
            dry,
            state: Mutex::new(State {
                monitor: Rect::default(),
                keys: Vec::new(),
                buttons: 0,
                moves: 0,
                moves_logged: Instant::now(),
            }),
        }
    }

    /// The monitor the picture shows (its place on the virtual desktop).
    pub fn set_monitor(&self, r: Rect) {
        self.state.lock().unwrap().monitor = r;
    }

    fn send(&self, inputs: &[INPUT], what: impl FnOnce() -> String) {
        if self.dry {
            eprintln!("input (dry): {}", what());
            return;
        }
        let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
        if (sent as usize) < inputs.len() {
            // Blocked: an elevated window has the focus, or the secure desktop is up.
            eprintln!("input: Windows took {sent} of {} events ({what})", inputs.len(), what = what());
        }
    }

    /// The absolute pointer position for a point on the picture.
    fn at(&self, x: u16, y: u16) -> (i32, i32) {
        let monitor = self.state.lock().unwrap().monitor;
        let (px, py) = picture_to_screen(x, y, monitor);
        screen_to_absolute(px, py, virtual_desktop())
    }

    pub fn mouse_move(&self, x: u16, y: u16) {
        let (dx, dy) = self.at(x, y);
        if self.dry {
            let mut s = self.state.lock().unwrap();
            s.moves += 1;
            if s.moves_logged.elapsed().as_secs() >= 1 {
                eprintln!("input (dry): {} pointer moves, the last to {dx},{dy} of 65535", s.moves);
                s.moves = 0;
                s.moves_logged = Instant::now();
            }
            return;
        }
        let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        self.send(&[mouse_input(flags, dx, dy, 0)], || format!("move to {dx},{dy}"));
    }

    pub fn apply(&self, e: &InputEvent) {
        match *e {
            InputEvent::Key { code, down, repeat } => {
                let Some(s) = stroke(code) else { return };
                {
                    let mut st = self.state.lock().unwrap();
                    st.keys.retain(|&k| k != code);
                    if down {
                        st.keys.push(code);
                    }
                }
                self.send(&[key_input(s, down)], || {
                    format!("key {code:#04x} {}{} as {s:?}", if down { "down" } else { "up" }, if repeat { " (repeat)" } else { "" })
                });
            }
            InputEvent::Button { button: b, down, x, y } => {
                let Some((press, release, data)) = button(b) else { return };
                {
                    let mut st = self.state.lock().unwrap();
                    if down {
                        st.buttons |= 1 << b;
                    } else {
                        st.buttons &= !(1 << b);
                    }
                }
                let (dx, dy) = self.at(x, y);
                let flags = MOUSEEVENTF_MOVE
                    | MOUSEEVENTF_ABSOLUTE
                    | MOUSEEVENTF_VIRTUALDESK
                    | if down { press } else { release };
                self.send(&[mouse_input(flags, dx, dy, data)], || {
                    format!("button {b} {} at {dx},{dy}", if down { "down" } else { "up" })
                });
            }
            InputEvent::Scroll { dx, dy } => {
                let mut inputs = Vec::new();
                if dy != 0 {
                    inputs.push(mouse_input(MOUSEEVENTF_WHEEL, 0, 0, dy as i32 as u32));
                }
                if dx != 0 {
                    inputs.push(mouse_input(MOUSEEVENTF_HWHEEL, 0, 0, dx as i32 as u32));
                }
                if !inputs.is_empty() {
                    self.send(&inputs, || format!("scroll {dx},{dy}"));
                }
            }
            InputEvent::ReleaseAll => self.release_all(),
        }
    }

    /// Lets go of every key and button held.
    fn release_all(&self) {
        let (held, buttons) = {
            let mut st = self.state.lock().unwrap();
            (std::mem::take(&mut st.keys), std::mem::take(&mut st.buttons))
        };
        let mut inputs: Vec<INPUT> = held.iter().rev().filter_map(|&k| stroke(k)).map(|s| key_input(s, false)).collect();
        for b in 0..8u8 {
            if buttons & (1 << b) != 0
                && let Some((_, release, data)) = button(b)
            {
                inputs.push(mouse_input(release, 0, 0, data));
            }
        }
        if !inputs.is_empty() {
            self.send(&inputs, || format!("release {} keys and buttons {buttons:#b}", held.len()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_scan_codes() {
        assert_eq!(stroke(hid::A), Some(Stroke::Scan { code: 0x1E, extended: false }));
        assert_eq!(stroke(hid::UP), Some(Stroke::Scan { code: 0x48, extended: true }));
        assert_eq!(stroke(hid::RIGHT_ALT), Some(Stroke::Scan { code: 0x38, extended: true }));
        assert_eq!(stroke(hid::LEFT_GUI), Some(Stroke::Scan { code: 0x5B, extended: true }));
        assert_eq!(stroke(hid::KP_ENTER), Some(Stroke::Scan { code: 0x1C, extended: true }));
        assert_eq!(stroke(hid::PAUSE), Some(Stroke::Virtual { vk: VK_PAUSE.0, extended: false }));
        assert_eq!(stroke(hid::NUM_LOCK), Some(Stroke::Virtual { vk: VK_NUMLOCK.0, extended: true }));
        assert_eq!(stroke(0x03), None);
        // Every key in the table becomes something.
        for u in 0x04..=0xE7u16 {
            if keys::to_windows_scancode(u).is_some() {
                assert!(stroke(u).is_some(), "{u:#x}");
            }
        }
    }

    #[test]
    fn key_inputs_carry_the_flags() {
        let i = key_input(Stroke::Scan { code: 0x48, extended: true }, false);
        let ki = unsafe { i.Anonymous.ki };
        assert_eq!(i.r#type, INPUT_KEYBOARD);
        assert_eq!(ki.wScan, 0x48);
        assert_eq!(ki.dwFlags, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
        let ki = unsafe { key_input(Stroke::Virtual { vk: VK_PAUSE.0, extended: false }, true).Anonymous.ki };
        assert_eq!(ki.wVk, VK_PAUSE);
        assert_eq!(ki.dwFlags, KEYBD_EVENT_FLAGS(0));
    }

    #[test]
    fn the_picture_maps_onto_the_monitor() {
        let m = Rect { left: 1920, top: -200, width: 2560, height: 1440 };
        assert_eq!(picture_to_screen(0, 0, m), (1920, -200));
        assert_eq!(picture_to_screen(65535, 65535, m), (1920 + 2559, -200 + 1439));
        assert_eq!(picture_to_screen(32768, 32768, m), (1920 + 1280, -200 + 720));
    }

    #[test]
    fn absolute_coordinates_land_on_the_pixel() {
        // Two monitors: 1920×1080 at the origin, 2560×1440 to its right and 200 px higher.
        let desk = Rect { left: 0, top: -200, width: 1920 + 2560, height: 1440 };
        for px in [0, 1, 17, 1919, 1920, 2000, 4479] {
            for py in [-200, 0, 1, 1239] {
                let (nx, ny) = screen_to_absolute(px, py, desk);
                assert!((0..=65535).contains(&nx) && (0..=65535).contains(&ny));
                // Windows maps back by truncating or by rounding: both land on the pixel.
                let back = |n: i32, len: i32| (n as i64 * len as i64 / 65536) as i32;
                let round = |n: i32, len: i32| ((n as f64) * len as f64 / 65536.0).round() as i32;
                assert_eq!(back(nx, desk.width) + desk.left, px);
                assert_eq!(back(ny, desk.height) + desk.top, py);
                assert_eq!(round(nx, desk.width) + desk.left, px);
                assert_eq!(round(ny, desk.height) + desk.top, py);
            }
        }
        // Off the desktop: clamped to its edge.
        assert_eq!(screen_to_absolute(-50, 5000, desk).0, screen_to_absolute(0, 0, desk).0);
    }

    #[test]
    fn buttons_map_to_windows_flags() {
        assert_eq!(button(BUTTON_LEFT).unwrap().0, MOUSEEVENTF_LEFTDOWN);
        assert_eq!(button(BUTTON_RIGHT).unwrap().1, MOUSEEVENTF_RIGHTUP);
        assert_eq!(button(BUTTON_BACK).unwrap(), (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1 as u32));
        assert_eq!(button(BUTTON_FORWARD).unwrap().2, XBUTTON2 as u32);
        assert!(button(9).is_none());
    }
}
