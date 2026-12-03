//! Keys on the wire: USB HID usages (keyboard page), which name a key by where it sits, not
//! what it types, the same on every OS. A viewer turns its own key codes into these; a host
//! turns them into its own. Tables for Windows scan codes, macOS virtual key codes and Linux
//! evdev codes.
//!
//! The two keys ISO keyboards add follow the ISO (Nordic, German, UK…) layout: the key left
//! of 1 is `GRAVE` and the one left of Z is `NON_US_BACKSLASH`, which macOS calls § and `
//! (kVK_ISO_Section and kVK_ANSI_Grave) on such keyboards.

/// HID usages, keyboard/keypad page (0x07).
pub mod hid {
    pub const A: u16 = 0x04;
    pub const Z: u16 = 0x1D;
    pub const N1: u16 = 0x1E;
    pub const N0: u16 = 0x27;
    pub const ENTER: u16 = 0x28;
    pub const ESCAPE: u16 = 0x29;
    pub const BACKSPACE: u16 = 0x2A;
    pub const TAB: u16 = 0x2B;
    pub const SPACE: u16 = 0x2C;
    pub const MINUS: u16 = 0x2D;
    pub const EQUAL: u16 = 0x2E;
    pub const LEFT_BRACKET: u16 = 0x2F;
    pub const RIGHT_BRACKET: u16 = 0x30;
    pub const BACKSLASH: u16 = 0x31;
    pub const NON_US_HASH: u16 = 0x32;
    pub const SEMICOLON: u16 = 0x33;
    pub const QUOTE: u16 = 0x34;
    pub const GRAVE: u16 = 0x35;
    pub const COMMA: u16 = 0x36;
    pub const PERIOD: u16 = 0x37;
    pub const SLASH: u16 = 0x38;
    pub const CAPS_LOCK: u16 = 0x39;
    pub const F1: u16 = 0x3A;
    pub const F12: u16 = 0x45;
    pub const PRINT_SCREEN: u16 = 0x46;
    pub const SCROLL_LOCK: u16 = 0x47;
    pub const PAUSE: u16 = 0x48;
    pub const INSERT: u16 = 0x49;
    pub const HOME: u16 = 0x4A;
    pub const PAGE_UP: u16 = 0x4B;
    pub const DELETE: u16 = 0x4C;
    pub const END: u16 = 0x4D;
    pub const PAGE_DOWN: u16 = 0x4E;
    pub const RIGHT: u16 = 0x4F;
    pub const LEFT: u16 = 0x50;
    pub const DOWN: u16 = 0x51;
    pub const UP: u16 = 0x52;
    pub const NUM_LOCK: u16 = 0x53;
    pub const KP_SLASH: u16 = 0x54;
    pub const KP_ASTERISK: u16 = 0x55;
    pub const KP_MINUS: u16 = 0x56;
    pub const KP_PLUS: u16 = 0x57;
    pub const KP_ENTER: u16 = 0x58;
    pub const KP_1: u16 = 0x59;
    pub const KP_9: u16 = 0x61;
    pub const KP_0: u16 = 0x62;
    pub const KP_PERIOD: u16 = 0x63;
    pub const NON_US_BACKSLASH: u16 = 0x64;
    pub const APPLICATION: u16 = 0x65;
    pub const KP_EQUAL: u16 = 0x67;
    pub const F13: u16 = 0x68;
    pub const F24: u16 = 0x73;
    pub const MUTE: u16 = 0x7F;
    pub const VOLUME_UP: u16 = 0x80;
    pub const VOLUME_DOWN: u16 = 0x81;
    pub const INTERNATIONAL1: u16 = 0x87;
    pub const INTERNATIONAL3: u16 = 0x89;
    pub const LEFT_CTRL: u16 = 0xE0;
    pub const LEFT_SHIFT: u16 = 0xE1;
    pub const LEFT_ALT: u16 = 0xE2;
    pub const LEFT_GUI: u16 = 0xE3;
    pub const RIGHT_CTRL: u16 = 0xE4;
    pub const RIGHT_SHIFT: u16 = 0xE5;
    pub const RIGHT_ALT: u16 = 0xE6;
    pub const RIGHT_GUI: u16 = 0xE7;

    pub fn is_modifier(u: u16) -> bool {
        (LEFT_CTRL..=RIGHT_GUI).contains(&u)
    }
}

use hid::*;

/// (HID usage, Windows set-1 scan code with 0xE000 for the extended ones, macOS kVK, evdev).
/// 0xFFFF where the OS has no such key.
const NONE: u16 = 0xFFFF;
#[rustfmt::skip]
const TABLE: &[(u16, u16, u16, u16)] = &[
    // Letters
    (0x04, 0x1E, 0x00, 30), (0x05, 0x30, 0x0B, 48), (0x06, 0x2E, 0x08, 46), (0x07, 0x20, 0x02, 32),
    (0x08, 0x12, 0x0E, 18), (0x09, 0x21, 0x03, 33), (0x0A, 0x22, 0x05, 34), (0x0B, 0x23, 0x04, 35),
    (0x0C, 0x17, 0x22, 23), (0x0D, 0x24, 0x26, 36), (0x0E, 0x25, 0x28, 37), (0x0F, 0x26, 0x25, 38),
    (0x10, 0x32, 0x2E, 50), (0x11, 0x31, 0x2D, 49), (0x12, 0x18, 0x1F, 24), (0x13, 0x19, 0x23, 25),
    (0x14, 0x10, 0x0C, 16), (0x15, 0x13, 0x0F, 19), (0x16, 0x1F, 0x01, 31), (0x17, 0x14, 0x11, 20),
    (0x18, 0x16, 0x20, 22), (0x19, 0x2F, 0x09, 47), (0x1A, 0x11, 0x0D, 17), (0x1B, 0x2D, 0x07, 45),
    (0x1C, 0x15, 0x10, 21), (0x1D, 0x2C, 0x06, 44),
    // Digits 1–9, 0
    (0x1E, 0x02, 0x12, 2), (0x1F, 0x03, 0x13, 3), (0x20, 0x04, 0x14, 4), (0x21, 0x05, 0x15, 5),
    (0x22, 0x06, 0x17, 6), (0x23, 0x07, 0x16, 7), (0x24, 0x08, 0x1A, 8), (0x25, 0x09, 0x1C, 9),
    (0x26, 0x0A, 0x19, 10), (0x27, 0x0B, 0x1D, 11),
    // Editing and punctuation
    (ENTER, 0x1C, 0x24, 28), (ESCAPE, 0x01, 0x35, 1), (BACKSPACE, 0x0E, 0x33, 14), (TAB, 0x0F, 0x30, 15),
    (SPACE, 0x39, 0x31, 57), (MINUS, 0x0C, 0x1B, 12), (EQUAL, 0x0D, 0x18, 13),
    (LEFT_BRACKET, 0x1A, 0x21, 26), (RIGHT_BRACKET, 0x1B, 0x1E, 27), (BACKSLASH, 0x2B, 0x2A, 43),
    (SEMICOLON, 0x27, 0x29, 39), (QUOTE, 0x28, 0x27, 40), (GRAVE, 0x29, 0x0A, 41),
    (COMMA, 0x33, 0x2B, 51), (PERIOD, 0x34, 0x2F, 52), (SLASH, 0x35, 0x2C, 53),
    (NON_US_BACKSLASH, 0x56, 0x32, 86), (CAPS_LOCK, 0x3A, 0x39, 58),
    // F1–F12
    (0x3A, 0x3B, 0x7A, 59), (0x3B, 0x3C, 0x78, 60), (0x3C, 0x3D, 0x63, 61), (0x3D, 0x3E, 0x76, 62),
    (0x3E, 0x3F, 0x60, 63), (0x3F, 0x40, 0x61, 64), (0x40, 0x41, 0x62, 65), (0x41, 0x42, 0x64, 66),
    (0x42, 0x43, 0x65, 67), (0x43, 0x44, 0x6D, 68), (0x44, 0x57, 0x67, 87), (0x45, 0x58, 0x6F, 88),
    // F13–F20 (macOS has up to F20)
    (0x68, 0x64, 0x69, 183), (0x69, 0x65, 0x6B, 184), (0x6A, 0x66, 0x71, 185), (0x6B, 0x67, 0x6A, 186),
    (0x6C, 0x68, 0x40, 187), (0x6D, 0x69, 0x4F, 188), (0x6E, 0x6A, 0x50, 189), (0x6F, 0x6B, 0x5A, 190),
    (0x70, 0x6C, NONE, 191), (0x71, 0x6D, NONE, 192), (0x72, 0x6E, NONE, 193), (0x73, 0x76, NONE, 194),
    // Navigation
    (PRINT_SCREEN, 0xE037, NONE, 99), (SCROLL_LOCK, 0x46, NONE, 70), (PAUSE, 0x45, NONE, 119),
    (INSERT, 0xE052, 0x72, 110), (HOME, 0xE047, 0x73, 102), (PAGE_UP, 0xE049, 0x74, 104),
    (DELETE, 0xE053, 0x75, 111), (END, 0xE04F, 0x77, 107), (PAGE_DOWN, 0xE051, 0x79, 109),
    (RIGHT, 0xE04D, 0x7C, 106), (LEFT, 0xE04B, 0x7B, 105), (DOWN, 0xE050, 0x7D, 108), (UP, 0xE048, 0x7E, 103),
    // Keypad
    (NUM_LOCK, 0xE045, 0x47, 69), (KP_SLASH, 0xE035, 0x4B, 98), (KP_ASTERISK, 0x37, 0x43, 55),
    (KP_MINUS, 0x4A, 0x4E, 74), (KP_PLUS, 0x4E, 0x45, 78), (KP_ENTER, 0xE01C, 0x4C, 96),
    (0x59, 0x4F, 0x53, 79), (0x5A, 0x50, 0x54, 80), (0x5B, 0x51, 0x55, 81), (0x5C, 0x4B, 0x56, 75),
    (0x5D, 0x4C, 0x57, 76), (0x5E, 0x4D, 0x58, 77), (0x5F, 0x47, 0x59, 71), (0x60, 0x48, 0x5B, 72),
    (0x61, 0x49, 0x5C, 73), (KP_0, 0x52, 0x52, 82), (KP_PERIOD, 0x53, 0x41, 83), (KP_EQUAL, 0x59, 0x51, 117),
    // Media
    (MUTE, 0xE020, 0x4A, 113), (VOLUME_UP, 0xE030, 0x48, 115), (VOLUME_DOWN, 0xE02E, 0x49, 114),
    // Japanese and the menu key
    (INTERNATIONAL1, 0x73, 0x5E, 89), (INTERNATIONAL3, 0x7D, 0x5D, 124), (APPLICATION, 0xE05D, 0x6E, 127),
    // Modifiers
    (LEFT_CTRL, 0x1D, 0x3B, 29), (LEFT_SHIFT, 0x2A, 0x38, 42), (LEFT_ALT, 0x38, 0x3A, 56), (LEFT_GUI, 0xE05B, 0x37, 125),
    (RIGHT_CTRL, 0xE01D, 0x3E, 97), (RIGHT_SHIFT, 0x36, 0x3C, 54), (RIGHT_ALT, 0xE038, 0x3D, 100), (RIGHT_GUI, 0xE05C, 0x36, 126),
];

fn find(f: impl Fn(&(u16, u16, u16, u16)) -> bool) -> Option<&'static (u16, u16, u16, u16)> {
    TABLE.iter().find(|e| f(e))
}

/// A Windows scan code (set 1; 0xE0xx for extended keys) to the HID usage.
pub fn from_windows_scancode(sc: u16) -> Option<u16> {
    find(|e| e.1 == sc).map(|e| e.0)
}

/// The HID usage to a Windows scan code (0xE0xx: send with the extended-key flag).
pub fn to_windows_scancode(usage: u16) -> Option<u16> {
    find(|e| e.0 == usage).map(|e| e.1).filter(|&c| c != NONE)
}

/// A macOS virtual key code (kVK_*) to the HID usage. The macOS-only fn key has none.
pub fn from_mac(kvk: u16) -> Option<u16> {
    find(|e| e.2 == kvk).map(|e| e.0)
}

/// The HID usage to a macOS virtual key code.
pub fn to_mac(usage: u16) -> Option<u16> {
    find(|e| e.0 == usage).map(|e| e.2).filter(|&c| c != NONE)
}

/// A Linux evdev key code (KEY_*) to the HID usage.
pub fn from_evdev(code: u16) -> Option<u16> {
    find(|e| e.3 == code).map(|e| e.0)
}

/// The HID usage to a Linux evdev key code.
pub fn to_evdev(usage: u16) -> Option<u16> {
    find(|e| e.0 == usage).map(|e| e.3).filter(|&c| c != NONE)
}

/// A key's name as gpui and most UI toolkits give it ("a", "enter", "f5", "left", "-"…),
/// for viewers that only see names. Layout-dependent: it names what the key types on a US
/// layout, so other layouts' letters (æ, ø, å) have none.
pub fn from_name(name: &str) -> Option<u16> {
    let n = name.to_ascii_lowercase();
    let b = n.as_bytes();
    if b.len() == 1 {
        let c = b[0];
        return Some(match c {
            b'a'..=b'z' => A + (c - b'a') as u16,
            b'1'..=b'9' => N1 + (c - b'1') as u16,
            b'0' => N0,
            b'-' => MINUS,
            b'=' => EQUAL,
            b'[' => LEFT_BRACKET,
            b']' => RIGHT_BRACKET,
            b'\\' => BACKSLASH,
            b';' => SEMICOLON,
            b'\'' => QUOTE,
            b'`' => GRAVE,
            b',' => COMMA,
            b'.' => PERIOD,
            b'/' => SLASH,
            b' ' => SPACE,
            _ => return None,
        });
    }
    if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
        return match f {
            1..=12 => Some(F1 + f - 1),
            13..=24 => Some(F13 + f - 13),
            _ => None,
        };
    }
    Some(match n.as_str() {
        "enter" | "return" => ENTER,
        "escape" | "esc" => ESCAPE,
        "backspace" => BACKSPACE,
        "tab" => TAB,
        "space" => SPACE,
        "capslock" | "caps_lock" => CAPS_LOCK,
        "insert" => INSERT,
        "delete" => DELETE,
        "home" => HOME,
        "end" => END,
        "pageup" => PAGE_UP,
        "pagedown" => PAGE_DOWN,
        "left" => LEFT,
        "right" => RIGHT,
        "up" => UP,
        "down" => DOWN,
        "menu" | "application" => APPLICATION,
        "printscreen" => PRINT_SCREEN,
        "scrolllock" => SCROLL_LOCK,
        "pause" => PAUSE,
        "numlock" => NUM_LOCK,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_usage_round_trips_where_the_os_has_the_key() {
        let mut seen = std::collections::HashSet::new();
        for &(u, sc, kvk, ev) in TABLE {
            assert!(seen.insert(u), "usage {u:#x} twice");
            assert_eq!(from_windows_scancode(sc), Some(u), "scan code {sc:#x}");
            assert_eq!(to_windows_scancode(u), Some(sc));
            if kvk != NONE {
                assert_eq!(from_mac(kvk), Some(u), "kVK {kvk:#x}");
                assert_eq!(to_mac(u), Some(kvk));
            }
            if ev != NONE {
                assert_eq!(from_evdev(ev), Some(u), "evdev {ev}");
                assert_eq!(to_evdev(u), Some(ev));
            }
        }
    }

    #[test]
    fn known_keys() {
        // Windows scan codes, macOS and Linux codes of a few keys by name.
        assert_eq!(from_windows_scancode(0x23), Some(from_name("h").unwrap())); // H
        assert_eq!(to_mac(from_name("h").unwrap()), Some(0x04));
        assert_eq!(to_mac(LEFT_GUI), Some(0x37)); // ⊞ is ⌘
        assert_eq!(to_mac(LEFT_ALT), Some(0x3A)); // Alt is ⌥
        assert_eq!(to_windows_scancode(UP), Some(0xE048));
        assert_eq!(to_evdev(from_name("a").unwrap()), Some(30));
        assert_eq!(from_name("F12"), Some(F12));
        assert_eq!(from_name("f24"), Some(F24));
        // The ISO keys: left of 1 is § on a Mac, left of Z is `.
        assert_eq!(to_mac(GRAVE), Some(0x0A));
        assert_eq!(to_mac(NON_US_BACKSLASH), Some(0x32));
    }
}
