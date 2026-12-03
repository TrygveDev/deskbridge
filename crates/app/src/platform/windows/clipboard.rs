//! The clipboard, shared with the Mac: text copied here goes to the Mac's pasteboard, and
//! text copied on the Mac lands here. A hidden window listens for clipboard changes
//! (`AddClipboardFormatListener`) and writes what comes from the Mac.
//!
//! Only text, and only what's copied while connected. What password managers mark as
//! private (`ExcludeClipboardContentFromMonitorProcessing`, or not for clipboard history)
//! stays on this PC, and text from the Mac isn't sent back.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::Sender;

use proto::clipboard::CLIPBOARD_MAX;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::viewer::net::Command;

const CF_UNICODETEXT: u32 = 13;
const WM_CLIPBOARDUPDATE: u32 = 0x031D;
/// Text from the Mac is waiting in `INCOMING`.
const WM_APP_WRITE: u32 = WM_APP + 1;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static COMMANDS: Mutex<Option<Sender<Command>>> = Mutex::new(None);
static INCOMING: Mutex<Option<String>> = Mutex::new(None);
/// The clipboard's sequence number right after we wrote the Mac's text (not to send it back).
static OURS: AtomicU32 = AtomicU32::new(0);
/// The last text that went either way: the same again isn't news (some apps announce one
/// copy twice, and our own write of the Mac's text comes back as a change too).
static LAST: Mutex<Option<String>> = Mutex::new(None);
/// "Share the clipboard" under the gear.
static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// Starts watching the clipboard; what's copied goes out through `commands`.
pub fn start(commands: Sender<Command>, enabled: bool) {
    set_enabled(enabled);
    *COMMANDS.lock().unwrap() = Some(commands);
    std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(|| unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return };
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: module.into(),
                lpszClassName: w!("macbridge-clipboard"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("macbridge-clipboard"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(module.into()),
                None,
            ) else {
                eprintln!("clipboard: no window");
                return;
            };
            WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
            if AddClipboardFormatListener(hwnd).is_err() {
                eprintln!("clipboard: can't listen for changes");
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        })
        .expect("spawn clipboard");
}

/// Text copied on the Mac: onto this PC's clipboard.
pub fn set_text(text: String) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    *INCOMING.lock().unwrap() = Some(text);
    let h = WINDOW.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), WM_APP_WRITE, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLIPBOARDUPDATE => {
                if ENABLED.load(Ordering::Relaxed)
                    && GetClipboardSequenceNumber() != OURS.load(Ordering::Relaxed)
                    && let Some(text) = read(hwnd)
                    && LAST.lock().unwrap().as_ref() != Some(&text)
                    && let Some(tx) = COMMANDS.lock().unwrap().as_ref()
                {
                    *LAST.lock().unwrap() = Some(text.clone());
                    let _ = tx.send(Command::Clipboard(text));
                }
                LRESULT(0)
            }
            WM_APP_WRITE => {
                if let Some(text) = INCOMING.lock().unwrap().take() {
                    write(hwnd, &text);
                    *LAST.lock().unwrap() = Some(text.replace("\r\n", "\n"));
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// The clipboard opens for one window at a time; someone else may hold it a moment.
unsafe fn open(hwnd: HWND) -> bool {
    for _ in 0..10 {
        if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

/// The clipboard's text, unless there's none, it's marked private, or it's too big.
unsafe fn read(hwnd: HWND) -> Option<String> {
    unsafe {
        let exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        if exclude != 0 && IsClipboardFormatAvailable(exclude).is_ok() {
            return None;
        }
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() || !open(hwnd) {
            return None;
        }
        let text = (|| {
            // Marked "not for clipboard history" (a DWORD 0): a password.
            let history = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
            if history != 0
                && let Ok(h) = GetClipboardData(history)
            {
                let g = HGLOBAL(h.0);
                let p = GlobalLock(g) as *const u32;
                let allowed = p.is_null() || GlobalSize(g) < 4 || p.read_unaligned() != 0;
                let _ = GlobalUnlock(g);
                if !allowed {
                    return None;
                }
            }
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let global = HGLOBAL(h.0);
            let p = GlobalLock(global) as *const u16;
            if p.is_null() {
                return None;
            }
            let units = GlobalSize(global) / 2;
            let s = std::slice::from_raw_parts(p, units);
            let len = s.iter().position(|&c| c == 0).unwrap_or(units);
            // The Mac wants \n line endings.
            let text = String::from_utf16_lossy(&s[..len]).replace("\r\n", "\n");
            let _ = GlobalUnlock(global);
            Some(text)
        })();
        let _ = CloseClipboard();
        text.filter(|t| !t.is_empty() && t.len() <= CLIPBOARD_MAX)
    }
}

/// Puts `text` on the clipboard, Windows line endings and all.
unsafe fn write(hwnd: HWND, text: &str) {
    unsafe {
        let wide: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect();
        let Ok(global) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else { return };
        let p = GlobalLock(global) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(global));
            return;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(global);
        if !open(hwnd) {
            let _ = GlobalFree(Some(global));
            return;
        }
        let _ = EmptyClipboard();
        if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(global.0))).is_err() {
            let _ = GlobalFree(Some(global));
        }
        let _ = CloseClipboard();
        OURS.store(GetClipboardSequenceNumber(), Ordering::Relaxed);
    }
}
