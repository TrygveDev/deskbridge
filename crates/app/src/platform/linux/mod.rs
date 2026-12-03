//! The viewer on Linux: OpenH264 decodes on a thread and the picture is painted as a gpui image
//! (`video`), cpal plays the sound (`audio`), gpui's clipboard is shared (`clipboard`), and the
//! mouse and keys come from gpui's events.

mod audio;
pub mod clipboard;
mod video;
mod yuv;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::Sender;

use proto::client::CursorImage;

use crate::viewer::state::{Job, Shared};

pub use super::portable::{animations_enabled, raise_thread_priority, set_aspect};

/// Mouse and keys come from gpui's events.
pub const NATIVE_INPUT: bool = false;

pub fn video_spawn(shared: Arc<Shared>) -> Sender<Job> {
    video::spawn(shared)
}

pub fn audio_spawn(shared: Arc<Shared>) {
    audio::spawn(shared)
}

/// The picture, fitted to the window over black.
pub fn video_element(shared: &Arc<Shared>) -> Option<gpui::AnyElement> {
    Some(video::element(shared))
}

/// The other computer's pointer: an empty image means it's drawn into the picture, so ours
/// hides over the picture; otherwise ours stays the usual arrow.
pub fn set_remote_cursor(img: CursorImage) {
    video::POINTER_IN_VIDEO.store(img.width == 0 || img.height == 0, Ordering::Relaxed);
}

/// The mouse goes over there (streaming, no menu open).
static FORWARDING: AtomicBool = AtomicBool::new(false);
/// The controls (window pixels: left, top, right, bottom), while they show.
static CONTROLS: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];

fn forwarding() -> bool {
    FORWARDING.load(Ordering::Relaxed)
}

/// Whether a point (logical pixels) is over the controls.
fn over_controls(p: gpui::Point<gpui::Pixels>, scale: f32) -> bool {
    let [l, t, r, b] = CONTROLS.each_ref().map(|a| a.load(Ordering::Relaxed));
    let (x, y) = ((f32::from(p.x) * scale) as i32, (f32::from(p.y) * scale) as i32);
    r > l && b > t && x >= l && x < r && y >= t && y < b
}

/// The viewer window's native side: just what the picture needs to know to hide the pointer.
pub struct Native;

pub fn attach(_window: &gpui::Window, _shared: &Arc<Shared>) -> Native {
    Native
}

impl Native {
    /// Unknown natively: the viewer tracks the pointer from gpui's mouse events.
    pub fn pointer(&self) -> Option<(i32, i32)> {
        None
    }

    pub fn set_forwarding(&self, on: bool) {
        FORWARDING.store(on, Ordering::Relaxed);
    }

    pub fn set_controls_rect(&self, r: Option<(i32, i32, i32, i32)>) {
        let (l, t, r, b) = r.unwrap_or_default();
        for (slot, v) in CONTROLS.iter().zip([l, t, r, b]) {
            slot.store(v, Ordering::Relaxed);
        }
    }

    pub fn set_grip_rect(&self, _r: Option<(i32, i32, i32, i32)>) {}
}
