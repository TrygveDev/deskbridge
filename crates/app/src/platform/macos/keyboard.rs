//! Keys on macOS: a local event monitor sees every key event of this app before AppKit acts
//! on it, so ⌘Q, ⌘W, ⌘H and the menu's other shortcuts reach the other computer while it has
//! the keys, instead of acting here. They go by position (virtual key code → HID usage): the
//! other computer's keyboard layout makes the characters. (⌘Tab and the like stay with macOS:
//! the system takes them before any app sees them.)

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType, NSWindow};
use proto::keys;

use crate::viewer::input;

thread_local! {
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

/// The caps lock key: macOS reports its state changing, once per press.
const KVK_CAPS_LOCK: u16 = 0x39;

/// Starts taking the keys of `window` while it's the key window (main thread).
pub fn start(window: Retained<NSWindow>) {
    let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        let e = unsafe { event.as_ref() };
        if window.isKeyWindow() && handle(e) {
            std::ptr::null_mut() // taken: AppKit never sees it
        } else {
            event.as_ptr()
        }
    });
    let mask = NSEventMask::KeyDown | NSEventMask::KeyUp | NSEventMask::FlagsChanged;
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
    if monitor.is_none() {
        eprintln!("keyboard: no event monitor; keys come from gpui");
    }
    MONITOR.with(|m| *m.borrow_mut() = monitor);
}

/// True to swallow the event (it went to the other computer, or was an app shortcut).
fn handle(e: &NSEvent) -> bool {
    let code = e.keyCode();
    let Some(usage) = keys::from_mac(code) else { return false };
    let kind = e.r#type();
    if kind == NSEventType::KeyDown {
        input::key(usage, true)
    } else if kind == NSEventType::KeyUp {
        input::key(usage, false)
    } else if kind == NSEventType::FlagsChanged {
        if code == KVK_CAPS_LOCK {
            // One event per press, whichever way the light goes: a whole press over there.
            let taken = input::key(usage, true);
            input::key(usage, false);
            return taken;
        }
        match modifier_down(code, e.modifierFlags().0 as u64) {
            Some(down) => input::key(usage, down),
            None => false,
        }
    } else {
        false
    }
}

/// Whether the modifier key `code` is down now, from the event's flags: the side-specific
/// (device) bits if the keyboard sets them, else the plain ones.
fn modifier_down(code: u16, flags: u64) -> Option<bool> {
    // NX_DEVICE*KEYMASK, and NSEventModifierFlag{Shift,Control,Option,Command}.
    let (device, plain) = match code {
        0x38 => (0x0002, 1 << 17), // left shift
        0x3C => (0x0004, 1 << 17), // right shift
        0x3B => (0x0001, 1 << 18), // left control
        0x3E => (0x2000, 1 << 18), // right control
        0x3A => (0x0020, 1 << 19), // left option
        0x3D => (0x0040, 1 << 19), // right option
        0x37 => (0x0008, 1 << 20), // left command
        0x36 => (0x0010, 1 << 20), // right command
        _ => return None,
    };
    const ALL_DEVICE: u64 = 0x0002 | 0x0004 | 0x0001 | 0x2000 | 0x0020 | 0x0040 | 0x0008 | 0x0010;
    if flags & ALL_DEVICE != 0 || flags & plain == 0 {
        Some(flags & device != 0)
    } else {
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_by_side() {
        // Left ⌘ down (device bit and the plain bit), then up (no bits).
        assert_eq!(modifier_down(0x37, (1 << 20) | 0x08), Some(true));
        assert_eq!(modifier_down(0x37, 0), Some(false));
        // Right ⌘ released while left ⌘ is still held.
        assert_eq!(modifier_down(0x36, (1 << 20) | 0x08), Some(false));
        // A keyboard without device bits.
        assert_eq!(modifier_down(0x3A, 1 << 19), Some(true));
        assert_eq!(modifier_down(0x00, 0), None);
    }
}
