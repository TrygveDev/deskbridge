//! The viewer on Windows: Media Foundation decodes into D3D11 textures, a DirectComposition
//! swap chain under gpui's layer shows them, WASAPI plays the sound, a low-level hook takes
//! the keyboard and the window procedure the mouse.

pub mod audio;
pub mod clipboard;
mod decoder;
mod keyboard;
mod present;
pub mod winutil;

use std::sync::Arc;
use std::sync::mpsc::Sender;

use proto::client::CursorImage;
use windows::Win32::Foundation::HWND;

use crate::viewer::state::{Job, Shared};

/// The mouse and keyboard are taken natively (window procedure, keyboard hook), not from gpui.
pub const NATIVE_INPUT: bool = true;

pub use winutil::raise_thread_priority;

pub fn video_spawn(shared: Arc<Shared>) -> Sender<Job> {
    present::spawn(shared)
}

pub fn audio_spawn(shared: Arc<Shared>) {
    audio::spawn(shared)
}

/// The picture is drawn under gpui's layer by the presenter, not as an element.
pub fn video_element(_shared: &Arc<Shared>) -> Option<gpui::AnyElement> {
    None
}

pub fn animations_enabled() -> bool {
    winutil::animations_enabled()
}

/// The other computer's pointer shape, for this window's pointer over the picture.
pub fn set_remote_cursor(img: CursorImage) {
    winutil::set_mac_cursor(img)
}

/// The picture is `width` x `height`: the window keeps that shape.
pub fn set_aspect(width: u16, height: u16) {
    winutil::set_aspect(width, height)
}

/// The viewer window's native side.
pub struct Native {
    hwnd: Option<HWND>,
}

/// Hooks the viewer window: mouse forwarding, frame dragging, the keyboard hook.
pub fn attach(window: &gpui::Window, shared: &Arc<Shared>) -> Native {
    let hwnd = winutil::hwnd(window);
    if let Some(h) = hwnd {
        winutil::install(h);
        let _ = shared.window.set(h.0 as isize);
        keyboard::start(h);
    }
    Native { hwnd }
}

impl Native {
    /// The pointer in window pixels, while it's over the window.
    pub fn pointer(&self) -> Option<(i32, i32)> {
        self.hwnd.and_then(winutil::cursor_in_client)
    }

    /// The mouse goes to the other computer (except over the controls).
    pub fn set_forwarding(&self, on: bool) {
        winutil::set_forwarding(on)
    }

    /// Where the controls are (window pixels): the mouse there is ours.
    pub fn set_controls_rect(&self, r: Option<(i32, i32, i32, i32)>) {
        winutil::set_controls_rect(r)
    }

    /// Where the grip is: dragging it moves the window.
    pub fn set_grip_rect(&self, r: Option<(i32, i32, i32, i32)>) {
        winutil::set_grip_rect(r)
    }
}
