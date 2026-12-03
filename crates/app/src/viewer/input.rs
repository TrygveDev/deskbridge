//! Keyboard and mouse to the other computer, whichever OS each side runs.
//!
//! The platform layer catches keys (a low-level hook on Windows, an event monitor on macOS,
//! the window's key events on Linux), turns them into HID usages and hands them to `key`;
//! the mouse goes through `mouse_move` and `send` as fractions of the picture. Here: the
//! app's own shortcuts, which modifiers mean what between the two OSes, and making sure
//! every key that went down over there comes up again.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use proto::client::InputLink;
use proto::keys::hid;
use proto::{InputEvent, Os};

/// The session's input link while one is live.
static LINK: Mutex<Option<InputLink>> = Mutex::new(None);
/// Keys go to the other computer (streaming, and the UI says so).
static CAPTURE_KEYS: AtomicBool = AtomicBool::new(false);
/// Modifiers where the other side's keyboard has them (see `remap`).
static NATIVE_MODIFIERS: AtomicBool = AtomicBool::new(true);
/// The other computer's OS.
static REMOTE_OS: AtomicU8 = AtomicU8::new(Os::Other as u8);
/// Where the picture is in the window (window pixels): left, top, right, bottom.
static VIDEO: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];
/// Window pixels per stream pixel (f32 bits), for sizing the pointer.
static VIDEO_SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000);
/// App shortcuts pressed (Ctrl+Alt+Shift+key), for the UI to act on.
static HOTKEYS: AtomicU32 = AtomicU32::new(0);
pub const HOTKEY_FULLSCREEN: u32 = 1;
pub const HOTKEY_STATS: u32 = 2;
pub const HOTKEY_CONTROLS: u32 = 4;

/// Keys whose press went over (by HID usage, as pressed here), so their release does too.
static HELD: Mutex<Option<HashSet<u16>>> = Mutex::new(None);
static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Called once: `wake` pokes the UI (for the shortcuts).
pub fn init(wake: Box<dyn Fn() + Send + Sync>) {
    let _ = WAKE.set(wake);
    *HELD.lock().unwrap() = Some(HashSet::new());
}

pub fn set_link(link: Option<InputLink>) {
    let old = std::mem::replace(&mut *LINK.lock().unwrap(), link);
    if let Some(old) = old {
        old.send(InputEvent::ReleaseAll);
    }
    clear_held();
}

pub fn send(e: InputEvent) {
    if let Some(l) = LINK.lock().unwrap().as_ref() {
        l.send(e);
    }
}

pub fn mouse_move(x: u16, y: u16) {
    if let Some(l) = LINK.lock().unwrap().as_ref() {
        l.mouse_move(x, y);
    }
}

pub fn capturing_keys() -> bool {
    CAPTURE_KEYS.load(Ordering::Relaxed)
}

pub fn set_capture_keys(on: bool) {
    if CAPTURE_KEYS.swap(on, Ordering::Relaxed) && !on {
        release_all();
    }
}

/// "Keys where the other side has them": between a Mac and a PC, ⌘ goes on the key a Mac
/// keyboard has it (see `remap`).
pub fn set_native_modifiers(on: bool) {
    if NATIVE_MODIFIERS.swap(on, Ordering::Relaxed) != on {
        release_all();
    }
}

pub fn set_remote_os(os: Os) {
    if REMOTE_OS.swap(os as u8, Ordering::Relaxed) != os as u8 {
        release_all();
    }
}

pub fn remote_os() -> Os {
    Os::from_u8(REMOTE_OS.load(Ordering::Relaxed))
}

/// Let go of everything over there (focus went elsewhere).
pub fn release_all() {
    if clear_held() {
        send(InputEvent::ReleaseAll);
    }
}

fn clear_held() -> bool {
    HELD.lock().unwrap().as_mut().map(|h| !std::mem::take(h).is_empty()).unwrap_or(false)
}

/// Where the picture is in the window, and its scale; the platform hears of scale changes.
pub fn set_video(rect: (i32, i32, i32, i32), scale: f32) -> bool {
    for (slot, v) in VIDEO.iter().zip([rect.0, rect.1, rect.2, rect.3]) {
        slot.store(v, Ordering::Relaxed);
    }
    VIDEO_SCALE.swap(scale.to_bits(), Ordering::Relaxed) != scale.to_bits()
}

pub fn video_scale() -> f32 {
    f32::from_bits(VIDEO_SCALE.load(Ordering::Relaxed))
}

/// A point in window pixels as a fraction of the picture (clamped to its edges).
pub fn to_stream(x: i32, y: i32) -> Option<(u16, u16)> {
    let [l, t, r, b] = VIDEO.each_ref().map(|a| a.load(Ordering::Relaxed));
    if r <= l || b <= t {
        return None;
    }
    let f = |v: i32, lo: i32, hi: i32| (((v - lo) as f64 / (hi - lo - 1).max(1) as f64).clamp(0.0, 1.0) * 65535.0).round() as u16;
    Some((f(x, l, r), f(y, t, b)))
}

pub fn take_hotkeys() -> u32 {
    HOTKEYS.swap(0, Ordering::Relaxed)
}

/// Which key the other side gets for `usage` pressed here. Between a Mac and anything else
/// the modifiers sit differently: a Mac's from the space bar out are ⌘ ⌥ ⌃, a PC's Alt ⊞ Ctrl.
/// With `native` on, a PC controlling a Mac has ⌘ on Alt (where a Mac has it) and ⌥ on ⊞;
/// a Mac controlling a PC has Ctrl on ⌘, so ⌘C copies as it does on the Mac.
pub fn remap(usage: u16, local: Os, remote: Os, native: bool) -> u16 {
    use hid::*;
    let mac_here = local == Os::MacOs;
    let mac_there = remote == Os::MacOs;
    if mac_there && !mac_here {
        if usage == APPLICATION {
            return RIGHT_ALT; // the menu key: right ⌥
        }
        if native {
            return match usage {
                LEFT_ALT => LEFT_GUI,
                LEFT_GUI => LEFT_ALT,
                RIGHT_ALT => RIGHT_GUI, // AltGr: right ⌘ (the Mac host types AltGr symbols from it)
                RIGHT_GUI => RIGHT_ALT,
                u => u,
            };
        }
    } else if mac_here && !mac_there && native {
        return match usage {
            LEFT_GUI => LEFT_CTRL,
            LEFT_CTRL => LEFT_GUI,
            RIGHT_GUI => RIGHT_CTRL,
            RIGHT_CTRL => RIGHT_GUI,
            u => u,
        };
    }
    usage
}

/// A key that went elsewhere: if its press came over, it no longer counts as held here.
pub fn forget(usage: u16) {
    if let Some(h) = HELD.lock().unwrap().as_mut() {
        h.remove(&usage);
    }
}

/// A key here went down or up (HID usage, as on this keyboard). True if it was taken (sent
/// over, or an app shortcut), false to leave it to this computer.
pub fn key(usage: u16, down: bool) -> bool {
    let mut held = HELD.lock().unwrap();
    let Some(held) = held.as_mut() else { return false };
    if !CAPTURE_KEYS.load(Ordering::Relaxed) {
        // Released after we stopped taking keys: the other side was already told to let go.
        held.remove(&usage);
        return false;
    }
    // App shortcuts: Ctrl+Alt+Shift+F / S / M.
    if down {
        let has = |a: u16, b: u16| held.contains(&a) || held.contains(&b);
        if has(hid::LEFT_CTRL, hid::RIGHT_CTRL) && has(hid::LEFT_ALT, hid::RIGHT_ALT) && has(hid::LEFT_SHIFT, hid::RIGHT_SHIFT) {
            let hk = match usage {
                0x09 => HOTKEY_FULLSCREEN, // F
                0x16 => HOTKEY_STATS,      // S
                0x10 => HOTKEY_CONTROLS,   // M
                _ => 0,
            };
            if hk != 0 {
                HOTKEYS.fetch_or(hk, Ordering::Relaxed);
                if let Some(w) = WAKE.get() {
                    w();
                }
                return true;
            }
        }
    }
    let code = remap(usage, Os::this(), remote_os(), NATIVE_MODIFIERS.load(Ordering::Relaxed));
    if down {
        let repeat = !held.insert(usage);
        send(InputEvent::Key { code, down: true, repeat });
        true
    } else if held.remove(&usage) {
        send(InputEvent::Key { code, down: false, repeat: false });
        true
    } else {
        // Pressed before we had focus: this computer saw the press, so it gets the release.
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proto::keys::hid::*;

    #[test]
    fn modifiers_follow_the_other_side() {
        // A PC controlling a Mac: Alt is ⌘, ⊞ is ⌥, AltGr is right ⌘; or as printed.
        assert_eq!(remap(LEFT_ALT, Os::Windows, Os::MacOs, true), LEFT_GUI);
        assert_eq!(remap(LEFT_GUI, Os::Windows, Os::MacOs, true), LEFT_ALT);
        assert_eq!(remap(RIGHT_ALT, Os::Linux, Os::MacOs, true), RIGHT_GUI);
        assert_eq!(remap(LEFT_ALT, Os::Windows, Os::MacOs, false), LEFT_ALT);
        // A Mac controlling a PC: ⌘ is Ctrl.
        assert_eq!(remap(LEFT_GUI, Os::MacOs, Os::Windows, true), LEFT_CTRL);
        assert_eq!(remap(LEFT_GUI, Os::MacOs, Os::Windows, false), LEFT_GUI);
        // Same kind on both sides: nothing moves. Letters never do.
        assert_eq!(remap(LEFT_ALT, Os::Windows, Os::Linux, true), LEFT_ALT);
        assert_eq!(remap(LEFT_GUI, Os::MacOs, Os::MacOs, true), LEFT_GUI);
        assert_eq!(remap(0x04, Os::Windows, Os::MacOs, true), 0x04);
    }

    #[test]
    fn positions_map_onto_the_picture() {
        set_video((100, 50, 1100, 1050), 1.0);
        assert_eq!(to_stream(100, 50), Some((0, 0)));
        assert_eq!(to_stream(1099, 1049), Some((65535, 65535)));
        assert_eq!(to_stream(-5, 2000), Some((0, 65535)));
        let (x, _) = to_stream(600, 50).unwrap();
        assert!((32700..32900).contains(&x));
    }
}
