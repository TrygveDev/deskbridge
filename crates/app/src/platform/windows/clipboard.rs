//! The clipboard, shared with the other computer: text copied here goes there, and text copied
//! there lands here. A hidden window listens for clipboard changes (`AddClipboardFormatListener`)
//! and writes what comes from the other side. The viewer uses it through `start`, `set_text`
//! and `set_enabled`; sharing this PC uses a `Watcher` of its own.
//!
//! Only text, and only what's copied while connected. What password managers mark as
//! private (`ExcludeClipboardContentFromMonitorProcessing`, or not for clipboard history)
//! stays on this PC, and text from the other side isn't sent back.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};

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
/// Text from the other side is waiting in `incoming`.
const WM_APP_WRITE: u32 = WM_APP + 1;

/// Text read off this PC's clipboard, as it goes on the wire: \n line endings, and nothing
/// empty or too big.
pub fn to_wire(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n");
    (!text.is_empty() && text.len() <= CLIPBOARD_MAX).then_some(text)
}

/// Text from the other side, as this PC's clipboard wants it: UTF-16, \r\n, nul-terminated.
pub fn to_windows(text: &str) -> Vec<u16> {
    text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect()
}

/// Whether text may leave this PC, by the privacy markers on the clipboard: excluded from
/// monitoring at all, or `CanIncludeInClipboardHistory` set to 0 (a password manager's).
pub fn may_share(excluded: bool, history: Option<u32>) -> bool {
    !excluded && history != Some(0)
}

struct State {
    window: AtomicIsize,
    incoming: Mutex<Option<String>>,
    /// The clipboard's sequence number right after we wrote the other side's text.
    ours: AtomicU32,
    /// The last text that went either way: the same again isn't news (some apps announce one
    /// copy twice, and our own write comes back as a change too).
    last: Mutex<Option<String>>,
    enabled: AtomicBool,
    on_copy: Box<dyn Fn(String) + Send + Sync>,
}

/// Watches this PC's clipboard on a thread of its own, for as long as the process runs.
#[derive(Clone)]
pub struct Watcher(Arc<State>);

impl Watcher {
    /// Starts watching; `on_copy` gets text copied here while enabled.
    pub fn start(enabled: bool, on_copy: Box<dyn Fn(String) + Send + Sync>) -> Watcher {
        let state = Arc::new(State {
            window: AtomicIsize::new(0),
            incoming: Mutex::new(None),
            ours: AtomicU32::new(0),
            last: Mutex::new(None),
            enabled: AtomicBool::new(enabled),
            on_copy,
        });
        let s = state.clone();
        std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || unsafe {
                let Ok(module) = GetModuleHandleW(None) else { return };
                let class = WNDCLASSW {
                    lpfnWndProc: Some(wndproc),
                    hInstance: module.into(),
                    lpszClassName: w!("deskbridge-clipboard"),
                    ..Default::default()
                };
                // Fails harmlessly if a watcher before this one registered it.
                RegisterClassW(&class);
                let Ok(hwnd) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("deskbridge-clipboard"),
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
                // The window procedure finds the state here; the thread keeps it alive.
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Arc::as_ptr(&s) as isize);
                s.window.store(hwnd.0 as isize, Ordering::Relaxed);
                if AddClipboardFormatListener(hwnd).is_err() {
                    eprintln!("clipboard: can't listen for changes");
                }
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    DispatchMessageW(&msg);
                }
            })
            .expect("spawn clipboard");
        Watcher(state)
    }

    /// Whether copies here go across (and text from there is taken). Turning it on starts
    /// afresh: what was copied before isn't news.
    pub fn set_enabled(&self, on: bool) {
        if on && !self.0.enabled.load(Ordering::Relaxed) {
            *self.0.last.lock().unwrap() = None;
        }
        self.0.enabled.store(on, Ordering::Relaxed);
    }

    /// Text copied on the other side: onto this PC's clipboard (not sent back).
    pub fn set_text(&self, text: String) {
        if !self.0.enabled.load(Ordering::Relaxed) {
            return;
        }
        *self.0.incoming.lock().unwrap() = Some(text);
        let h = self.0.window.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as _)), WM_APP_WRITE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// The viewer's watcher (one per viewer process).
static VIEWER: OnceLock<Watcher> = OnceLock::new();

/// Starts watching the clipboard; what's copied goes out through `commands`.
pub fn start(commands: Sender<Command>, enabled: bool) {
    let commands = Mutex::new(commands);
    VIEWER.get_or_init(|| {
        Watcher::start(
            enabled,
            Box::new(move |text| {
                let _ = commands.lock().unwrap().send(Command::Clipboard(text));
            }),
        )
    });
}

pub fn set_enabled(on: bool) {
    if let Some(w) = VIEWER.get() {
        w.set_enabled(on);
    }
}

/// Text copied on the other computer: onto this PC's clipboard.
pub fn set_text(text: String) {
    if let Some(w) = VIEWER.get() {
        w.set_text(text);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if state.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let s = &*state;
        match msg {
            WM_CLIPBOARDUPDATE => {
                if s.enabled.load(Ordering::Relaxed)
                    && GetClipboardSequenceNumber() != s.ours.load(Ordering::Relaxed)
                    && let Some(text) = read(hwnd)
                    && s.last.lock().unwrap().as_ref() != Some(&text)
                {
                    *s.last.lock().unwrap() = Some(text.clone());
                    (s.on_copy)(text);
                }
                LRESULT(0)
            }
            WM_APP_WRITE => {
                if let Some(text) = s.incoming.lock().unwrap().take() {
                    write(hwnd, &text, &s.ours);
                    *s.last.lock().unwrap() = Some(text.replace("\r\n", "\n"));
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
        let excluded = exclude != 0 && IsClipboardFormatAvailable(exclude).is_ok();
        if !may_share(excluded, None) || IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() || !open(hwnd) {
            return None;
        }
        let text = (|| {
            // Marked "not for clipboard history" (a DWORD 0): a password.
            let history_format = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
            let mut history = None;
            if history_format != 0
                && let Ok(h) = GetClipboardData(history_format)
            {
                let g = HGLOBAL(h.0);
                let p = GlobalLock(g) as *const u32;
                if !p.is_null() && GlobalSize(g) >= 4 {
                    history = Some(p.read_unaligned());
                }
                let _ = GlobalUnlock(g);
            }
            if !may_share(false, history) {
                return None;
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
            let text = String::from_utf16_lossy(&s[..len]);
            let _ = GlobalUnlock(global);
            Some(text)
        })();
        let _ = CloseClipboard();
        to_wire(&text?)
    }
}

/// Puts `text` on the clipboard, Windows line endings and all, and notes the change as ours.
unsafe fn write(hwnd: HWND, text: &str, ours: &AtomicU32) {
    unsafe {
        let wide = to_windows(text);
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
        ours.store(GetClipboardSequenceNumber(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_endings_both_ways() {
        assert_eq!(to_wire("a\r\nb\r\n").as_deref(), Some("a\nb\n"));
        assert_eq!(to_wire("æ\nø").as_deref(), Some("æ\nø"));
        let w = to_windows("a\nb\r\nc");
        assert_eq!(String::from_utf16(&w[..w.len() - 1]).unwrap(), "a\r\nb\r\nc");
        assert_eq!(w.last(), Some(&0));
    }

    #[test]
    fn empty_and_huge_text_stay_here() {
        assert_eq!(to_wire(""), None);
        assert_eq!(to_wire(&"x".repeat(CLIPBOARD_MAX + 1)), None);
        assert!(to_wire(&"x".repeat(CLIPBOARD_MAX)).is_some());
    }

    #[test]
    fn private_items_stay_here() {
        assert!(may_share(false, None));
        assert!(may_share(false, Some(1)));
        assert!(!may_share(true, None));
        assert!(!may_share(false, Some(0)));
    }
}
