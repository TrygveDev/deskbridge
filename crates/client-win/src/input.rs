//! Keyboard and mouse to the Mac.
//!
//! Keys are caught by a low-level keyboard hook on a thread of its own, so the ones Windows
//! keeps for itself (⊞, Alt+Tab, Ctrl+Esc) reach the Mac too while macbridge is the active
//! window, and nothing waits on the UI. They go by position (scan code): the Mac's keyboard
//! layout makes the characters, so set the Mac to the same layout as this keyboard.
//!
//! The mouse is handled in the window procedure (winutil.rs); its position is sent as a
//! fraction of the picture, and Windows' own pointer stays the one you see, with the Mac's
//! pointer shape, so pointing never waits on the network.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use proto::InputEvent;
use proto::client::InputLink;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The session's input link while one is live.
static LINK: Mutex<Option<InputLink>> = Mutex::new(None);
static HWND_: AtomicIsize = AtomicIsize::new(0);
/// Keys go to the Mac (streaming, and the UI says so).
static CAPTURE_KEYS: AtomicBool = AtomicBool::new(false);
/// ⌘ on the key next to the space bar (Alt), as on a Mac keyboard; else on ⊞.
static MAC_LAYOUT: AtomicBool = AtomicBool::new(true);
/// Where the picture is in the window (client pixels): left, top, right, bottom.
static VIDEO: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];
/// Window pixels per stream pixel (f32 bits), for sizing the pointer.
static VIDEO_SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000);
/// App shortcuts pressed (Ctrl+Alt+Shift+key), for the UI to act on.
static HOTKEYS: AtomicU32 = AtomicU32::new(0);
pub const HOTKEY_FULLSCREEN: u32 = 1;
pub const HOTKEY_STATS: u32 = 2;
pub const HOTKEY_CONTROLS: u32 = 4;

/// Keys whose press went to the Mac (by scan code), so their release does too.
static HELD: Mutex<Option<HashSet<u16>>> = Mutex::new(None);
static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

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

pub fn set_capture_keys(on: bool) {
    if CAPTURE_KEYS.swap(on, Ordering::Relaxed) && !on {
        release_all();
    }
}

pub fn set_mac_layout(on: bool) {
    if MAC_LAYOUT.swap(on, Ordering::Relaxed) != on {
        release_all();
    }
}

/// Let go of everything on the Mac (focus went elsewhere).
pub fn release_all() {
    if clear_held() {
        send(InputEvent::ReleaseAll);
    }
}

fn clear_held() -> bool {
    HELD.lock().unwrap().as_mut().map(|h| !std::mem::take(h).is_empty()).unwrap_or(false)
}

pub fn set_video(rect: (i32, i32, i32, i32), scale: f32) {
    for (slot, v) in VIDEO.iter().zip([rect.0, rect.1, rect.2, rect.3]) {
        slot.store(v, Ordering::Relaxed);
    }
    if VIDEO_SCALE.swap(scale.to_bits(), Ordering::Relaxed) != scale.to_bits() {
        crate::winutil::post_cursor_update();
    }
}

pub fn video_scale() -> f32 {
    f32::from_bits(VIDEO_SCALE.load(Ordering::Relaxed))
}

/// A point in client pixels as a fraction of the picture (clamped to its edges).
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

/// Starts the keyboard hook thread. `wake` pokes the UI (for the shortcuts).
pub fn start(hwnd: HWND, wake: Box<dyn Fn() + Send + Sync>) {
    HWND_.store(hwnd.0 as isize, Ordering::Relaxed);
    let _ = WAKE.set(wake);
    *HELD.lock().unwrap() = Some(HashSet::new());
    std::thread::Builder::new()
        .name("keyboard".into())
        .spawn(|| unsafe {
            crate::winutil::raise_thread_priority("Games");
            let module = GetModuleHandleW(None).ok();
            let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), module.map(Into::into), 0) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("keyboard hook: {e}");
                    return;
                }
            };
            // Low-level hooks are called through this thread's message loop.
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hook);
        })
        .expect("spawn keyboard");
}

const SC_LCTRL: u16 = 0x1D;
const SC_RCTRL: u16 = 0xE01D;
const SC_LSHIFT: u16 = 0x2A;
const SC_RSHIFT: u16 = 0x36;
const SC_LALT: u16 = 0x38;
const SC_RALT: u16 = 0xE038;

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            if handle(wparam.0 as u32, kb) {
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// True to swallow the key (it went to the Mac).
fn handle(msg: u32, kb: &KBDLLHOOKSTRUCT) -> bool {
    let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let vk = VIRTUAL_KEY(kb.vkCode as u16);
    // Volume and media keys stay with Windows: the sound plays here.
    if matches!(
        vk,
        VK_VOLUME_MUTE
            | VK_VOLUME_DOWN
            | VK_VOLUME_UP
            | VK_MEDIA_NEXT_TRACK
            | VK_MEDIA_PREV_TRACK
            | VK_MEDIA_STOP
            | VK_MEDIA_PLAY_PAUSE
            | VK_SNAPSHOT
            | VK_PAUSE
    ) {
        return false;
    }
    let mut held = HELD.lock().unwrap();
    let Some(held) = held.as_mut() else { return false };
    let extended = kb.flags.0 & LLKHF_EXTENDED.0 != 0;
    let sc = (kb.scanCode & 0xFF) as u16 | if extended { 0xE000 } else { 0 };

    let ours = CAPTURE_KEYS.load(Ordering::Relaxed)
        && unsafe { GetForegroundWindow() }.0 as isize == HWND_.load(Ordering::Relaxed);
    if !ours {
        // Released after focus moved: the Mac was already told to let go.
        held.remove(&sc);
        return false;
    }
    // AltGr sends a made-up Left Ctrl first (scan code 0x21D); the Mac gets just the Alt.
    if kb.scanCode & 0x200 != 0 {
        return true;
    }
    // App shortcuts: Ctrl+Alt+Shift+F / S / M.
    if down {
        let has = |a: u16, b: u16| held.contains(&a) || held.contains(&b);
        if has(SC_LCTRL, SC_RCTRL) && has(SC_LALT, SC_RALT) && has(SC_LSHIFT, SC_RSHIFT) {
            let hk = match sc {
                0x21 => HOTKEY_FULLSCREEN,
                0x1F => HOTKEY_STATS,
                0x32 => HOTKEY_CONTROLS,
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
    let Some(code) = mac_key(sc, vk, MAC_LAYOUT.load(Ordering::Relaxed)) else { return false };
    if down {
        let repeat = !held.insert(sc);
        send(InputEvent::Key { code, down: true, repeat });
        true
    } else if held.remove(&sc) {
        send(InputEvent::Key { code, down: false, repeat: false });
        true
    } else {
        // Pressed before macbridge had focus: Windows saw the press, so it gets the release.
        false
    }
}

/// A PC key (set-1 scan code, 0xE0xx for extended keys) as a macOS virtual key code.
pub fn mac_key(sc: u16, vk: VIRTUAL_KEY, mac_layout: bool) -> Option<u16> {
    // Modifiers by layout: Mac order from the space bar out is ⌘ ⌥ ⌃; a PC's is Alt ⊞ Ctrl.
    let (lalt, lwin, ralt, rwin) = if mac_layout { (0x37, 0x3A, 0x36, 0x3D) } else { (0x3A, 0x37, 0x3D, 0x36) };
    if vk == VK_NUMLOCK {
        return Some(0x47); // keypad Clear, where a Mac keyboard has it
    }
    Some(match sc {
        0x01 => 0x35, // Esc
        0x02 => 0x12,
        0x03 => 0x13,
        0x04 => 0x14,
        0x05 => 0x15,
        0x06 => 0x17,
        0x07 => 0x16,
        0x08 => 0x1A,
        0x09 => 0x1C,
        0x0A => 0x19,
        0x0B => 0x1D,
        0x0C => 0x1B, // - (Norwegian +)
        0x0D => 0x18, // = (Norwegian \)
        0x0E => 0x33, // Backspace
        0x0F => 0x30, // Tab
        0x10 => 0x0C, // Q
        0x11 => 0x0D,
        0x12 => 0x0E,
        0x13 => 0x0F,
        0x14 => 0x11,
        0x15 => 0x10,
        0x16 => 0x20,
        0x17 => 0x22,
        0x18 => 0x1F,
        0x19 => 0x23, // P
        0x1A => 0x21, // [ (Å)
        0x1B => 0x1E, // ] (¨)
        0x1C => 0x24, // Enter
        0xE01C => 0x4C, // keypad Enter
        0x1D => 0x3B, // Left Ctrl
        0xE01D => 0x3E, // Right Ctrl
        0x1E => 0x00, // A
        0x1F => 0x01,
        0x20 => 0x02,
        0x21 => 0x03,
        0x22 => 0x05,
        0x23 => 0x04,
        0x24 => 0x26,
        0x25 => 0x28,
        0x26 => 0x25, // L
        0x27 => 0x29, // ; (Ø)
        0x28 => 0x27, // ' (Æ)
        0x29 => 0x0A, // the key left of 1 (§ |), as on an ISO Mac keyboard
        0x2A => 0x38, // Left Shift
        0x2B => 0x2A, // \ (Norwegian ')
        0x2C => 0x06, // Z
        0x2D => 0x07,
        0x2E => 0x08,
        0x2F => 0x09,
        0x30 => 0x0B,
        0x31 => 0x2D,
        0x32 => 0x2E, // M
        0x33 => 0x2B, // ,
        0x34 => 0x2F, // .
        0x35 => 0x2C, // / (-)
        0xE035 => 0x4B, // keypad /
        0x36 => 0x3C, // Right Shift
        0x37 => 0x43, // keypad *
        0x38 => lalt,
        0xE038 => ralt, // Right Alt / AltGr
        0x39 => 0x31, // Space
        0x3A => 0x39, // Caps Lock
        0x3B => 0x7A, // F1
        0x3C => 0x78,
        0x3D => 0x63,
        0x3E => 0x76,
        0x3F => 0x60,
        0x40 => 0x61,
        0x41 => 0x62,
        0x42 => 0x64,
        0x43 => 0x65,
        0x44 => 0x6D, // F10
        0x57 => 0x67, // F11
        0x58 => 0x6F, // F12
        0x64 => 0x69, // F13
        0x65 => 0x6B,
        0x66 => 0x71,
        0x67 => 0x6A,
        0x68 => 0x40,
        0x69 => 0x4F,
        0x6A => 0x50, // F19
        0x47 => 0x59, // keypad 7
        0x48 => 0x5B,
        0x49 => 0x5C,
        0x4A => 0x4E, // keypad -
        0x4B => 0x56,
        0x4C => 0x57,
        0x4D => 0x58,
        0x4E => 0x45, // keypad +
        0x4F => 0x53,
        0x50 => 0x54,
        0x51 => 0x55,
        0x52 => 0x52, // keypad 0
        0x53 => 0x41, // keypad .
        0x59 => 0x51, // keypad =
        0x56 => 0x32, // the key left of Z (< >), as on an ISO Mac keyboard
        0xE047 => 0x73, // Home
        0xE048 => 0x7E, // Up
        0xE049 => 0x74, // Page Up
        0xE04B => 0x7B, // Left
        0xE04D => 0x7C, // Right
        0xE04F => 0x77, // End
        0xE050 => 0x7D, // Down
        0xE051 => 0x79, // Page Down
        0xE052 => 0x72, // Insert → Help
        0xE053 => 0x75, // Delete → forward delete
        0xE05B => lwin, // Left ⊞
        0xE05C => rwin, // Right ⊞
        0xE05D => rwin, // Menu key
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_follow_the_layout() {
        // Mac layout: Alt is ⌘, ⊞ is ⌥, AltGr is right ⌘.
        assert_eq!(mac_key(0x38, VIRTUAL_KEY(0), true), Some(0x37));
        assert_eq!(mac_key(0xE05B, VIRTUAL_KEY(0), true), Some(0x3A));
        assert_eq!(mac_key(0xE038, VIRTUAL_KEY(0), true), Some(0x36));
        // Windows layout: ⊞ is ⌘, Alt is ⌥.
        assert_eq!(mac_key(0x38, VIRTUAL_KEY(0), false), Some(0x3A));
        assert_eq!(mac_key(0xE05B, VIRTUAL_KEY(0), false), Some(0x37));
        // Letters don't move; arrows are the extended codes, not the keypad's.
        assert_eq!(mac_key(0x1E, VIRTUAL_KEY(0), true), Some(0x00));
        assert_eq!(mac_key(0xE048, VIRTUAL_KEY(0), true), Some(0x7E));
        assert_eq!(mac_key(0x48, VIRTUAL_KEY(0), true), Some(0x5B));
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
