//! Keys on Windows: a low-level keyboard hook on a thread of its own, so the ones Windows
//! keeps for itself (⊞, Alt+Tab, Ctrl+Esc) reach the other computer too while the viewer is
//! the active window, and nothing waits on the UI. They go by position (scan code → HID
//! usage): the other computer's keyboard layout makes the characters.

use std::sync::atomic::{AtomicIsize, Ordering};

use proto::keys;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::viewer::input;

static HWND_: AtomicIsize = AtomicIsize::new(0);

/// Starts the keyboard hook thread for the viewer window `hwnd`.
pub fn start(hwnd: HWND) {
    HWND_.store(hwnd.0 as isize, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("keyboard".into())
        .spawn(|| unsafe {
            super::winutil::raise_thread_priority("Games");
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

/// True to swallow the key (it went to the other computer).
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
    // AltGr sends a made-up Left Ctrl first (scan code 0x21D); the other side gets just the Alt.
    if kb.scanCode & 0x200 != 0 {
        return input::capturing_keys() && foreground();
    }
    let extended = kb.flags.0 & LLKHF_EXTENDED.0 != 0;
    let sc = (kb.scanCode & 0xFF) as u16 | if extended { 0xE000 } else { 0 };
    let usage = if vk == VK_NUMLOCK { Some(keys::hid::NUM_LOCK) } else { keys::from_windows_scancode(sc) };
    let Some(usage) = usage else { return false };
    if !foreground() {
        // Another window's key (the other side was told to let go when focus moved).
        input::forget(usage);
        return false;
    }
    input::key(usage, down)
}

fn foreground() -> bool {
    unsafe { GetForegroundWindow() }.0 as isize == HWND_.load(Ordering::Relaxed)
}
