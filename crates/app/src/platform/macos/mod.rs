//! The viewer on macos. Not finished: input comes from gpui's events (see `portable`), and the
//! picture and sound are still to come.

use std::sync::Arc;
use std::sync::mpsc::Sender;

use proto::client::CursorImage;

use crate::viewer::state::{Job, Shared};

pub use super::portable::{Native, animations_enabled, attach, clipboard, raise_thread_priority, set_aspect};

/// Mouse and keys come from gpui's events.
pub const NATIVE_INPUT: bool = false;

/// Takes the frames (nothing decodes them yet).
pub fn video_spawn(_shared: Arc<Shared>) -> Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("present".into())
        .spawn(move || while rx.recv().is_ok() {})
        .expect("spawn present");
    tx
}

pub fn audio_spawn(_shared: Arc<Shared>) {}

pub fn video_element(_shared: &Arc<Shared>) -> Option<gpui::AnyElement> {
    None
}

pub fn set_remote_cursor(_img: CursorImage) {}
