//! The clipboard, shared with the other computer through gpui's (X11 or Wayland): text copied
//! here goes over, text copied there lands here.
//!
//! gpui's clipboard lives on the UI thread, so a foreground task started with the window
//! (`attach`) does the work a few times a second. It reads this computer's clipboard when the
//! window gains focus (that's when something copied in another app here can be pasted over
//! there), and on Wayland, where the read is cached until the clipboard changes, while focused
//! too. Text from the other side is written at once on X11; on Wayland only a focused window
//! may set the clipboard, so it waits for focus.
//!
//! Only text. Unlike Windows, Linux has no common "this is a password" mark that gpui shows us,
//! so what a password manager copies here goes over too (while sharing is on).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use gpui::{App, ClipboardItem};
use proto::clipboard::CLIPBOARD_MAX;

use crate::viewer::net::Command;

const POLL: Duration = Duration::from_millis(250);

static COMMANDS: Mutex<Option<Sender<Command>>> = Mutex::new(None);
/// Text from the other side, not yet on this clipboard.
static INCOMING: Mutex<Option<String>> = Mutex::new(None);
/// The last text that went either way, or was here to start with: the same again isn't news.
static LAST: Mutex<Option<String>> = Mutex::new(None);
/// "Share the clipboard" under the gear.
static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if !on {
        INCOMING.lock().unwrap().take();
    }
}

/// What's copied goes out through `commands` (once `attach` runs the watcher).
pub fn start(commands: Sender<Command>, enabled: bool) {
    set_enabled(enabled);
    *COMMANDS.lock().unwrap() = Some(commands);
}

/// Text copied over there: onto this clipboard.
pub fn set_text(text: String) {
    if ENABLED.load(Ordering::Relaxed) {
        *INCOMING.lock().unwrap() = Some(text);
    }
}

/// Starts the watcher on gpui's foreground thread.
pub fn attach(cx: &mut App) {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty());
    cx.spawn(async move |cx| {
        // What's on the clipboard already isn't news.
        if cx.update(|cx| *LAST.lock().unwrap() = read(cx)).is_err() {
            return;
        }
        let mut was_focused = true;
        loop {
            cx.background_executor().timer(POLL).await;
            let Ok(focused) = cx.update(|cx| poll(cx, wayland, was_focused)) else { break };
            was_focused = focused;
        }
    })
    .detach();
}

/// One look; returns whether the window has the focus.
fn poll(cx: &mut App, wayland: bool, was_focused: bool) -> bool {
    let focused = cx.active_window().is_some();
    if !ENABLED.load(Ordering::Relaxed) {
        return focused;
    }
    if (focused || !wayland)
        && let Some(text) = INCOMING.lock().unwrap().take()
    {
        *LAST.lock().unwrap() = Some(text.replace("\r\n", "\n"));
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
    if focused
        && (!was_focused || wayland)
        && let Some(text) = read(cx)
    {
        let mut last = LAST.lock().unwrap();
        if last.as_ref() != Some(&text) {
            *last = Some(text.clone());
            if let Some(tx) = COMMANDS.lock().unwrap().as_ref() {
                let _ = tx.send(Command::Clipboard(text));
            }
        }
    }
    focused
}

/// The clipboard's text, unless there's none or it's too big.
fn read(cx: &App) -> Option<String> {
    let text = cx.read_from_clipboard()?.text()?.replace("\r\n", "\n");
    (!text.is_empty() && text.len() <= CLIPBOARD_MAX).then_some(text)
}
