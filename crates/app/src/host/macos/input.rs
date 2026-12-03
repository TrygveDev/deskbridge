//! Keyboard and mouse from the PC, played into macOS as Quartz events, as if they came from a
//! keyboard and mouse plugged into the Mac. macOS only allows this with the Accessibility
//! permission.
//!
//! Positions come as fractions of the streamed picture and land on the display being streamed.
//! Modifier state is tracked here and stamped on every event, so Cmd-click, Shift-drag and the
//! like work; double-clicks are counted here too (macOS takes the count from the event).
//!
//! Keys that type characters go through the PC's layout (see layout.rs), so what's printed on
//! the PC's keys is what the Mac types.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID,
    CGEventTapLocation, CGEventType, CGMouseButton, CGPreflightPostEventAccess, CGRequestPostEventAccess,
    CGScrollEventUnit,
};
use proto::InputEvent;

use super::layout::{self, MacLayout, Out, PcLayout};
use proto::wire::{BUTTON_BACK, BUTTON_FORWARD, BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};

/// Whether this process may post events; `ask` shows macOS's prompt (once).
pub fn allowed(ask: bool) -> bool {
    if ask { CGRequestPostEventAccess() } else { CGPreflightPostEventAccess() }
}

/// macOS's double-click time (the default setting) and how far apart two clicks may land.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_SLOP: f64 = 5.0;
/// Pixels per wheel notch (120 units). A notch on Windows scrolls three lines; about this.
const SCROLL_PER_NOTCH: f64 = 40.0;

// macOS virtual key codes (Carbon's kVK_*) with special handling.
const KVK_COMMAND: u16 = 0x37;
const KVK_SHIFT: u16 = 0x38;
const KVK_CAPS_LOCK: u16 = 0x39;
const KVK_OPTION: u16 = 0x3A;
const KVK_CONTROL: u16 = 0x3B;
const KVK_RIGHT_COMMAND: u16 = 0x36;
const KVK_RIGHT_SHIFT: u16 = 0x3C;
const KVK_RIGHT_OPTION: u16 = 0x3D;
const KVK_RIGHT_CONTROL: u16 = 0x3E;
const KVK_FUNCTION: u16 = 0x3F;

/// A modifier key's flags: the generic one, and the left/right ("device") bit real keyboards
/// also set (from IOKit's NX_DEVICE* masks), which some apps check.
fn modifier_flags(code: u16) -> Option<u64> {
    let f = |m: CGEventFlags, device: u64| m.0 | device;
    Some(match code {
        KVK_CONTROL => f(CGEventFlags::MaskControl, 0x0001),
        KVK_SHIFT => f(CGEventFlags::MaskShift, 0x0002),
        KVK_RIGHT_SHIFT => f(CGEventFlags::MaskShift, 0x0004),
        KVK_COMMAND => f(CGEventFlags::MaskCommand, 0x0008),
        KVK_RIGHT_COMMAND => f(CGEventFlags::MaskCommand, 0x0010),
        KVK_OPTION => f(CGEventFlags::MaskAlternate, 0x0020),
        KVK_RIGHT_OPTION => f(CGEventFlags::MaskAlternate, 0x0040),
        KVK_RIGHT_CONTROL => f(CGEventFlags::MaskControl, 0x2000),
        KVK_FUNCTION => CGEventFlags::MaskSecondaryFn.0,
        _ => return None,
    })
}

/// Flags a real Apple keyboard puts on some keys: arrows count as keypad + fn keys, the
/// navigation and function keys as fn keys, the keypad as keypad.
fn key_flags(code: u16) -> u64 {
    let (fn_, pad) = (CGEventFlags::MaskSecondaryFn.0, CGEventFlags::MaskNumericPad.0);
    match code {
        0x7B..=0x7E => fn_ | pad,
        // F1–F20, Home, End, Page Up/Down, Forward Delete, Help
        0x7A | 0x78 | 0x63 | 0x76 | 0x60 | 0x61 | 0x62 | 0x64 | 0x65 | 0x6D | 0x67 | 0x6F | 0x69 | 0x6B | 0x71
        | 0x6A | 0x40 | 0x4F | 0x50 | 0x5A | 0x73 | 0x77 | 0x74 | 0x79 | 0x75 | 0x72 => fn_,
        0x41 | 0x43 | 0x45 | 0x47 | 0x4B | 0x4C | 0x4E | 0x51..=0x59 | 0x5B | 0x5C => pad,
        _ => 0,
    }
}

/// What a key from the PC became on the Mac, for its repeats and release.
#[derive(Clone, Copy)]
enum Typed {
    /// Another key, with these flags (Shift and Option as the Mac layout needs them).
    Key(u16, u64),
    /// A character the Mac's layout has no key for.
    Text(char),
}

struct State {
    source: Option<CFRetained<CGEventSource>>,
    /// The PC keyboard's layout, and the Mac's (read on the main thread; see `set_mac_layout`).
    pc: Option<&'static PcLayout>,
    mac: Option<MacLayout>,
    /// Keys held that were sent as something else.
    typed: HashMap<u16, Typed>,
    display: CGDirectDisplayID,
    pos: CGPoint,
    /// Buttons held (bit per wire button number).
    buttons: u8,
    keys: BTreeSet<u16>,
    caps: bool,
    /// The last press, for counting double and triple clicks.
    last_press: Option<(u8, Instant, CGPoint, i64)>,
    scroll_rest: (f64, f64),
}

pub struct Injector {
    state: Mutex<State>,
}

// The event source is a CF object used only under the lock.
unsafe impl Send for Injector {}
unsafe impl Sync for Injector {}

impl Injector {
    pub fn new(pc: Option<&'static PcLayout>) -> Injector {
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
        // Don't lock out the Mac's own trackpad for a moment after each event we post.
        CGEventSource::set_local_events_suppression_interval(source.as_deref(), 0.0);
        Injector {
            state: Mutex::new(State {
                source,
                pc,
                mac: None,
                typed: HashMap::new(),
                display: objc2_core_graphics::CGMainDisplayID(),
                pos: CGPoint { x: 0.0, y: 0.0 },
                buttons: 0,
                keys: BTreeSet::new(),
                caps: false,
                last_press: None,
                scroll_rest: (0.0, 0.0),
            }),
        }
    }

    /// The keyboard type events are posted as (the Mac layout is read for it).
    pub fn keyboard_type(&self) -> u32 {
        CGEventSource::keyboard_type(self.state.lock().unwrap().source.as_deref())
    }

    /// The id of the Mac layout keys are translated to, if any.
    pub fn mac_layout(&self) -> Option<String> {
        self.state.lock().unwrap().mac.as_ref().map(|m| m.id.clone())
    }

    /// The Mac's keyboard layout changed (or was read for the first time).
    pub fn set_mac_layout(&self, mac: Option<MacLayout>) {
        self.state.lock().unwrap().mac = mac;
    }

    /// The keyboard typing over there: a PC layout to type its symbols as printed, or None to
    /// send keys by position only (a Mac viewer, whose keyboard matches this Mac's).
    pub fn set_pc_layout(&self, pc: Option<&'static PcLayout>) {
        let mut s = self.state.lock().unwrap();
        if s.pc.map(|p| p.name) != pc.map(|p| p.name) {
            s.release_all();
            s.pc = pc;
        }
    }

    /// Input lands on this display from now on (the one being streamed).
    pub fn set_display(&self, id: CGDirectDisplayID) {
        self.state.lock().unwrap().display = id;
    }

    pub fn mouse_move(&self, x: u16, y: u16) {
        let mut s = self.state.lock().unwrap();
        let p = s.point(x, y);
        let (ty, button) = if s.buttons & 1 << BUTTON_LEFT != 0 {
            (CGEventType::LeftMouseDragged, CGMouseButton::Left)
        } else if s.buttons & 1 << BUTTON_RIGHT != 0 {
            (CGEventType::RightMouseDragged, CGMouseButton::Right)
        } else if s.buttons != 0 {
            (CGEventType::OtherMouseDragged, CGMouseButton::Center)
        } else {
            (CGEventType::MouseMoved, CGMouseButton::Left)
        };
        let (dx, dy) = (p.x - s.pos.x, p.y - s.pos.y);
        s.pos = p;
        if let Some(ev) = CGEvent::new_mouse_event(s.source.as_deref(), ty, p, button) {
            CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventDeltaX, dx.round() as i64);
            CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventDeltaY, dy.round() as i64);
            s.post(&ev);
        }
    }

    pub fn apply(&self, e: &InputEvent) {
        let mut s = self.state.lock().unwrap();
        match *e {
            // Keys come as HID usages; posted as this Mac's virtual key codes.
            InputEvent::Key { code, down, repeat } => {
                if let Some(kvk) = proto::keys::to_mac(code) {
                    s.key(kvk, down, repeat)
                }
            }
            InputEvent::Button { button, down, x, y } => {
                let p = s.point(x, y);
                s.pos = p;
                s.button(button, down);
            }
            InputEvent::Scroll { dx, dy } => s.scroll(dx, dy),
            InputEvent::ReleaseAll => s.release_all(),
        }
    }
}

impl State {
    /// A fraction of the picture to a point on the global desktop.
    fn point(&self, x: u16, y: u16) -> CGPoint {
        let b = CGDisplayBounds(self.display);
        let fx = x as f64 / 65535.0;
        let fy = y as f64 / 65535.0;
        CGPoint {
            x: (b.origin.x + fx * b.size.width).clamp(b.origin.x, b.origin.x + b.size.width - 1.0),
            y: (b.origin.y + fy * b.size.height).clamp(b.origin.y, b.origin.y + b.size.height - 1.0),
        }
    }

    fn flags(&self) -> u64 {
        let held = self.keys.iter().filter_map(|&k| modifier_flags(k)).fold(0, |a, b| a | b);
        let caps = if self.caps { CGEventFlags::MaskAlphaShift.0 } else { 0 };
        held | caps | CGEventFlags::MaskNonCoalesced.0
    }

    /// Posts a mouse or wheel event with the modifiers held now.
    fn post(&self, ev: &CGEvent) {
        CGEvent::set_flags(Some(ev), CGEventFlags(self.flags()));
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(ev));
    }

    fn key(&mut self, code: u16, down: bool, repeat: bool) {
        if code == KVK_CAPS_LOCK {
            // A toggle: flip on the press; the light on the PC keyboard doesn't matter.
            if down && !repeat {
                self.caps = !self.caps;
            }
            if let Some(ev) = CGEvent::new_keyboard_event(self.source.as_deref(), code, down) {
                CGEvent::set_type(Some(&ev), CGEventType::FlagsChanged);
                CGEvent::set_flags(Some(&ev), CGEventFlags(self.flags()));
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
            }
            return;
        }
        if down {
            self.keys.insert(code);
        } else if !self.keys.remove(&code) {
            return; // never pressed here: nothing to let go of
        }
        if modifier_flags(code).is_none() {
            let typed = if !down {
                self.typed.remove(&code)
            } else if repeat {
                self.typed.get(&code).copied()
            } else {
                let t = self.translate(code);
                match t {
                    Some(t) => self.typed.insert(code, t),
                    None => self.typed.remove(&code),
                };
                t
            };
            if let Some(t) = typed {
                self.post_typed(t, down, repeat);
                return;
            }
        }
        let Some(ev) = CGEvent::new_keyboard_event(self.source.as_deref(), code, down) else { return };
        if modifier_flags(code).is_some() {
            CGEvent::set_type(Some(&ev), CGEventType::FlagsChanged);
            CGEvent::set_flags(Some(&ev), CGEventFlags(self.flags()));
        } else {
            CGEvent::set_flags(Some(&ev), CGEventFlags(self.flags() | key_flags(code)));
            if repeat {
                CGEvent::set_integer_value_field(Some(&ev), CGEventField::KeyboardEventAutorepeat, 1);
            }
        }
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
    }

    /// What `code` should be on the Mac to type what the PC's layout would: None to send it
    /// as it is (it types that anyway, or it's a shortcut).
    fn translate(&self, code: u16) -> Option<Typed> {
        let (pc, mac) = (self.pc?, self.mac.as_ref()?);
        let held = |keys: &[u16]| keys.iter().any(|k| self.keys.contains(k));
        // Shortcuts, and the Mac's own ⌥ characters, go by position.
        if held(&[KVK_COMMAND, KVK_CONTROL, KVK_RIGHT_CONTROL, KVK_OPTION]) {
            return None;
        }
        // AltGr is the right-hand ⌘ or ⌥, depending on how the PC app lays out the modifiers.
        let altgr = held(&[KVK_RIGHT_COMMAND, KVK_RIGHT_OPTION]);
        let shift = held(&[KVK_SHIFT, KVK_RIGHT_SHIFT]);
        let out = pc.typed(code, shift, altgr, self.caps);
        if out == Out::None {
            return None;
        }
        match mac.find(out) {
            Some((key, mods)) if key == code && !altgr && mods == if shift { layout::SHIFT } else { 0 } => None,
            Some((key, mods)) => {
                let mut flags = CGEventFlags::MaskNonCoalesced.0 | key_flags(key);
                if mods & layout::SHIFT != 0 {
                    flags |= modifier_flags(KVK_SHIFT).unwrap_or(0);
                }
                if mods & layout::OPTION != 0 {
                    flags |= modifier_flags(KVK_OPTION).unwrap_or(0);
                }
                Some(Typed::Key(key, flags))
            }
            None => match out {
                Out::Char(c) => Some(Typed::Text(c)),
                _ => None,
            },
        }
    }

    fn post_typed(&self, typed: Typed, down: bool, repeat: bool) {
        let (key, flags, text) = match typed {
            Typed::Key(key, flags) => (key, flags, None),
            Typed::Text(c) => (0, CGEventFlags::MaskNonCoalesced.0, Some(c)),
        };
        let Some(ev) = CGEvent::new_keyboard_event(self.source.as_deref(), key, down) else { return };
        if let Some(c) = text {
            let mut units = [0u16; 2];
            let units = c.encode_utf16(&mut units);
            unsafe { CGEvent::keyboard_set_unicode_string(Some(&ev), units.len() as _, units.as_ptr()) };
        }
        CGEvent::set_flags(Some(&ev), CGEventFlags(flags));
        if repeat {
            CGEvent::set_integer_value_field(Some(&ev), CGEventField::KeyboardEventAutorepeat, 1);
        }
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
    }

    fn button(&mut self, button: u8, down: bool) {
        if button > BUTTON_FORWARD {
            return;
        }
        let bit = 1u8 << button;
        if down == (self.buttons & bit != 0) {
            return; // already so
        }
        let p = self.pos;
        let now = Instant::now();
        let clicks = if down {
            let n = match self.last_press {
                Some((b, at, q, n))
                    if b == button
                        && now.duration_since(at) < DOUBLE_CLICK
                        && (q.x - p.x).abs() <= DOUBLE_CLICK_SLOP
                        && (q.y - p.y).abs() <= DOUBLE_CLICK_SLOP =>
                {
                    n + 1
                }
                _ => 1,
            };
            self.last_press = Some((button, now, p, n));
            self.buttons |= bit;
            n
        } else {
            self.buttons &= !bit;
            self.last_press.map(|l| l.3).unwrap_or(1)
        };
        let (ty, cg_button, number) = match (button, down) {
            (BUTTON_LEFT, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left, 0),
            (BUTTON_LEFT, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left, 0),
            (BUTTON_RIGHT, true) => (CGEventType::RightMouseDown, CGMouseButton::Right, 1),
            (BUTTON_RIGHT, false) => (CGEventType::RightMouseUp, CGMouseButton::Right, 1),
            (b, true) => (CGEventType::OtherMouseDown, CGMouseButton::Center, other_number(b)),
            (b, false) => (CGEventType::OtherMouseUp, CGMouseButton::Center, other_number(b)),
        };
        if let Some(ev) = CGEvent::new_mouse_event(self.source.as_deref(), ty, p, cg_button) {
            CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventClickState, clicks);
            CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventButtonNumber, number);
            self.post(&ev);
        }
    }

    fn scroll(&mut self, dx: i16, dy: i16) {
        // Pixels, carrying fractions over (precision touchpads send small steps).
        let (rx, ry) = self.scroll_rest;
        let x = rx + dx as f64 * SCROLL_PER_NOTCH / 120.0;
        let y = ry + dy as f64 * SCROLL_PER_NOTCH / 120.0;
        let (px, py) = (x.trunc(), y.trunc());
        self.scroll_rest = (x - px, y - py);
        if px == 0.0 && py == 0.0 {
            return;
        }
        if let Some(ev) = CGEvent::new_scroll_wheel_event2(
            self.source.as_deref(),
            CGScrollEventUnit::Pixel,
            2,
            py as i32,
            px as i32,
            0,
        ) {
            self.post(&ev);
        }
    }

    fn release_all(&mut self) {
        for b in BUTTON_LEFT..=BUTTON_FORWARD {
            if self.buttons & 1 << b != 0 {
                self.button(b, false);
            }
        }
        // Ordinary keys first, then the modifiers.
        let (mods, keys): (Vec<u16>, Vec<u16>) = self.keys.iter().partition(|&&k| modifier_flags(k).is_some());
        for k in keys.into_iter().chain(mods) {
            self.key(k, false, false);
        }
        self.scroll_rest = (0.0, 0.0);
    }
}

/// macOS numbers the middle button 2 and the side buttons 3 and 4.
fn other_number(b: u8) -> i64 {
    match b {
        BUTTON_MIDDLE => 2,
        BUTTON_BACK => 3,
        _ => 4,
    }
}
