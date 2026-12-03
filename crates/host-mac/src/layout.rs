//! The PC keyboard's layout, typed on the Mac. Keys come from the PC by position, and the Mac's
//! input source makes the characters. That's right for letters, but a Mac layout and a Windows
//! layout of the same name differ in the symbols: on Apple's Norwegian layout @ is the key the
//! PC has ' on, AltGr+2 (⌥2) is ™, | and \ are on ⌥7. So for the keys that type characters,
//! this looks up what the PC would have typed, finds the key (and Shift/Option) that types it
//! on the Mac's current layout, and sends that instead. Shortcuts (with ⌘, ⌃ or the Mac's ⌥)
//! go through by position, as before.

use std::collections::HashMap;
use std::ffi::c_void;

use objc2_core_foundation::{CFData, CFString};

/// What a key types: nothing of note, a character, or a dead key (an accent waiting for the
/// next letter), named by the accent it types on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Out {
    None,
    Char(char),
    Dead(char),
}

use Out::{Char as C, Dead as D, None as N};

/// A PC layout: per macOS key code the PC sends (it maps by position, as on an ISO Mac
/// keyboard), what the key types plain, with Shift and with AltGr. Letters also follow Caps Lock.
pub struct PcLayout {
    pub name: &'static str,
    keys: &'static [(u16, [Out; 3])],
    letters: &'static [(u16, char)],
}

/// Windows' Norwegian (nb-NO) keyboard.
pub static NORWEGIAN: PcLayout = PcLayout {
    name: "norwegian",
    keys: &[
        (0x0A, [C('|'), C('§'), N]),
        (0x12, [C('1'), C('!'), N]),
        (0x13, [C('2'), C('"'), C('@')]),
        (0x14, [C('3'), C('#'), C('£')]),
        (0x15, [C('4'), C('¤'), C('$')]),
        (0x17, [C('5'), C('%'), C('€')]),
        (0x16, [C('6'), C('&'), N]),
        (0x1A, [C('7'), C('/'), C('{')]),
        (0x1C, [C('8'), C('('), C('[')]),
        (0x19, [C('9'), C(')'), C(']')]),
        (0x1D, [C('0'), C('='), C('}')]),
        (0x1B, [C('+'), C('?'), N]),
        (0x18, [C('\\'), D('`'), D('´')]),
        (0x1E, [D('¨'), D('^'), D('~')]),
        (0x2A, [C('\''), C('*'), N]),
        (0x32, [C('<'), C('>'), N]),
        (0x2B, [C(','), C(';'), N]),
        (0x2F, [C('.'), C(':'), N]),
        (0x2C, [C('-'), C('_'), N]),
        (0x0E, [N, N, C('€')]),
        (0x2E, [N, N, C('µ')]),
    ],
    letters: &[
        (0x0C, 'q'), (0x0D, 'w'), (0x0E, 'e'), (0x0F, 'r'), (0x11, 't'), (0x10, 'y'), (0x20, 'u'), (0x22, 'i'),
        (0x1F, 'o'), (0x23, 'p'), (0x21, 'å'), (0x00, 'a'), (0x01, 's'), (0x02, 'd'), (0x03, 'f'), (0x05, 'g'),
        (0x04, 'h'), (0x26, 'j'), (0x28, 'k'), (0x25, 'l'), (0x29, 'ø'), (0x27, 'æ'), (0x06, 'z'), (0x07, 'x'),
        (0x08, 'c'), (0x09, 'v'), (0x0B, 'b'), (0x2D, 'n'), (0x2E, 'm'),
    ],
};

pub fn by_name(name: &str) -> Option<&'static PcLayout> {
    [&NORWEGIAN].into_iter().find(|l| l.name == name)
}

impl PcLayout {
    /// What `code` types on the PC with Shift, AltGr and Caps Lock as given.
    pub fn typed(&self, code: u16, shift: bool, altgr: bool, caps: bool) -> Out {
        let layer = if altgr { 2 } else { shift as usize };
        let out = self.keys.iter().find(|k| k.0 == code).map_or(N, |k| k.1[layer]);
        if out != N || altgr {
            return out;
        }
        match self.letters.iter().find(|l| l.0 == code) {
            Some(&(_, c)) if shift != caps => C(c.to_uppercase().next().unwrap_or(c)),
            Some(&(_, c)) => C(c),
            None => N,
        }
    }
}

/// Shift and Option, as the Mac layout needs them for a character.
pub const SHIFT: u8 = 1;
pub const OPTION: u8 = 2;

/// The Mac's current keyboard layout, backwards: which key (and Shift/Option) types what.
pub struct MacLayout {
    pub id: String,
    keys: HashMap<Out, (u16, u8)>,
}

impl MacLayout {
    pub fn find(&self, out: Out) -> Option<(u16, u8)> {
        self.keys.get(&out).copied()
    }
}

// Text Input Sources (Carbon). Only from the main thread.
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
    fn TISGetInputSourceProperty(source: *mut c_void, key: &CFString) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    static kTISPropertyInputSourceID: &'static CFString;
    fn UCKeyTranslate(
        layout: *const c_void,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_len: usize,
        len: *mut usize,
        chars: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

const KEY_DOWN: u16 = 0;
const SPACE: u16 = 0x31;

/// The keypad's keys: a character is looked for on the main keys first.
fn keypad(code: u16) -> bool {
    matches!(code, 0x41 | 0x43 | 0x45 | 0x47 | 0x4B | 0x4C | 0x4E | 0x51..=0x5C)
}

/// The id of the Mac's current layout (cheap: for noticing a change). Main thread only.
pub fn current_id() -> Option<String> {
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let id = (TISGetInputSourceProperty(source, kTISPropertyInputSourceID) as *const CFString)
            .as_ref()
            .map(|s| s.to_string());
        CFRelease(source);
        id
    }
}

/// Reads the Mac's current layout, as it types events of `keyboard_type`. Main thread only.
pub fn current(keyboard_type: u32) -> Option<MacLayout> {
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let id = (TISGetInputSourceProperty(source, kTISPropertyInputSourceID) as *const CFString)
            .as_ref()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) as *const CFData;
        let layout = data.as_ref().map(|d| {
            let bytes = d.byte_ptr() as *const c_void;
            // One character typed by `code` (Carbon modifier bits, shifted down a byte), and
            // whether it was a dead key; for a dead key, what it types before a space.
            let one = |code: u16, mods: u32| -> Option<Out> {
                let mut dead = 0u32;
                let mut chars = [0u16; 8];
                let mut len = 0usize;
                UCKeyTranslate(bytes, code, KEY_DOWN, mods, keyboard_type, 0, &mut dead, chars.len(), &mut len, chars.as_mut_ptr());
                let is_dead = dead != 0;
                if is_dead {
                    UCKeyTranslate(bytes, SPACE, KEY_DOWN, 0, keyboard_type, 0, &mut dead, chars.len(), &mut len, chars.as_mut_ptr());
                }
                let mut it = char::decode_utf16(chars[..len].iter().copied()).filter_map(Result::ok);
                match (it.next(), it.next()) {
                    (Some(c), None) if is_dead => Some(D(c)),
                    (Some(c), None) if !c.is_control() => Some(C(c)),
                    _ => None,
                }
            };
            let mut keys = HashMap::new();
            // The main keys before the keypad, and fewest modifiers first.
            for pad in [false, true] {
                for mods in [0, SHIFT, OPTION, SHIFT | OPTION] {
                    let carbon = (if mods & SHIFT != 0 { 0x02 } else { 0 }) | (if mods & OPTION != 0 { 0x08 } else { 0 });
                    for code in (0u16..0x80).filter(|&c| keypad(c) == pad) {
                        if let Some(out) = one(code, carbon) {
                            keys.entry(out).or_insert((code, mods));
                        }
                    }
                }
            }
            MacLayout { id, keys }
        });
        CFRelease(source);
        layout
    }
}
