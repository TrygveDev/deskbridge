//! The viewer on macOS: VideoToolbox decodes on the media engine into IOSurface-backed pixel
//! buffers that gpui draws as a surface under the controls; cpal plays the sound; an event
//! monitor takes the keys (⌘Q and friends included) while the window is key; the mouse comes
//! from gpui's events.

mod audio;
pub mod clipboard;
mod keyboard;
mod video;
mod window;

use std::sync::Arc;
use std::sync::mpsc::Sender;

use proto::client::CursorImage;

use crate::viewer::state::{Job, Shared};

/// The mouse comes from gpui's events; the keys from an event monitor (see `NATIVE_KEYS`).
pub const NATIVE_INPUT: bool = false;

pub fn video_spawn(shared: Arc<Shared>) -> Sender<Job> {
    video::spawn(shared)
}

pub fn audio_spawn(shared: Arc<Shared>) {
    audio::spawn(shared)
}

/// The newest decoded picture, fitted into the window (black around it), or black until the
/// first one is decoded.
pub fn video_element(shared: &Arc<Shared>) -> Option<gpui::AnyElement> {
    use core_foundation::base::TCFType;
    use gpui::{IntoElement, ParentElement, Styled, div, rgb};

    let picture = video::current(shared);
    window::check_cursor_scale();
    let mut d = div().size_full().bg(rgb(0x000000));
    if let Some(buffer) = picture {
        // The same pixel buffer, as the core-video crate's type that gpui takes.
        let raw = objc2_core_foundation::CFRetained::as_ptr(&buffer).as_ptr();
        let buffer = unsafe {
            core_video::pixel_buffer::CVPixelBuffer::wrap_under_get_rule(raw as core_video::pixel_buffer::CVPixelBufferRef)
        };
        d = d.child(gpui::surface(buffer).size_full());
    }
    Some(d.into_any_element())
}

/// Whether macOS wants interface animations (Accessibility › Display › Reduce motion).
pub fn animations_enabled() -> bool {
    window::animations_enabled()
}

/// Asks macOS to run the calling thread ahead of ordinary work.
pub fn raise_thread_priority(_task: &str) {
    window::raise_thread_priority()
}

/// The other computer's pointer shape, for this window's pointer over the picture.
pub fn set_remote_cursor(img: CursorImage) {
    window::set_remote_cursor(img)
}

/// The picture is `width` x `height`: the window keeps that shape.
pub fn set_aspect(width: u16, height: u16) {
    window::set_aspect(width, height)
}

/// The viewer window's native side.
pub struct Native;

/// Finds the window's NSWindow: the keyboard monitor, the pointer shape and the window's shape
/// hang on it.
pub fn attach(window: &gpui::Window, _shared: &Arc<Shared>) -> Native {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let view = match HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw()) {
        Some(RawWindowHandle::AppKit(h)) => Some(h.ns_view),
        _ => None,
    };
    match view {
        Some(v) => unsafe { window::install(v.cast()) },
        None => eprintln!("viewer: no AppKit view; keys and pointer shape stay with gpui"),
    }
    Native
}

impl Native {
    /// Unknown natively: the viewer tracks the pointer from gpui's mouse events.
    pub fn pointer(&self) -> Option<(i32, i32)> {
        None
    }

    /// The mouse (and keys) go to the other computer; called from the UI's tick.
    pub fn set_forwarding(&self, on: bool) {
        window::set_forwarding(on)
    }

    /// Where the controls are (window pixels): the pointer there is ours.
    pub fn set_controls_rect(&self, r: Option<(i32, i32, i32, i32)>) {
        window::set_controls_rect(r)
    }

    pub fn set_grip_rect(&self, _r: Option<(i32, i32, i32, i32)>) {}
}
