//! Viewer pieces that work wherever gpui does: input from gpui's events, no native hooks.
//! The Linux module builds on these and replaces what it does better natively.

// Linux has its own `Native` and clipboard now (and macOS its own of everything).
#![cfg_attr(target_os = "linux", allow(dead_code))]

use std::sync::Arc;
use std::sync::mpsc::Sender;

use crate::viewer::net::Command;
use crate::viewer::state::Shared;

/// The viewer window's native side: nothing here (gpui's events do the work).
pub struct Native;

pub fn attach(_window: &gpui::Window, _shared: &Arc<Shared>) -> Native {
    Native
}

impl Native {
    /// Unknown natively: the viewer tracks the pointer from gpui's mouse events.
    pub fn pointer(&self) -> Option<(i32, i32)> {
        None
    }
    pub fn set_forwarding(&self, _on: bool) {}
    pub fn set_controls_rect(&self, _r: Option<(i32, i32, i32, i32)>) {}
    pub fn set_grip_rect(&self, _r: Option<(i32, i32, i32, i32)>) {}
}

pub fn animations_enabled() -> bool {
    true
}

pub fn raise_thread_priority(_task: &str) {}

pub fn set_aspect(_width: u16, _height: u16) {}

/// The clipboard isn't shared yet on this OS.
pub mod clipboard {
    use super::*;

    pub fn start(_commands: Sender<Command>, _enabled: bool) {}
    pub fn set_text(_text: String) {}
    pub fn set_enabled(_on: bool) {}
}
