//! What differs per OS for the viewer: decoding and showing the picture, playing the sound,
//! taking the keyboard and mouse, the clipboard. Each OS module offers the same items:
//!
//! - `NATIVE_INPUT`: the mouse and keys are taken natively (else the viewer uses gpui's events)
//! - `video_spawn`, `audio_spawn`, `video_element`, `set_remote_cursor`, `set_aspect`
//! - `attach(window, shared) -> Native`, with `pointer`, `set_forwarding`,
//!   `set_controls_rect`, `set_grip_rect`
//! - `clipboard::{start, set_text, set_enabled}`, `animations_enabled`, `raise_thread_priority`

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use self::macos::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use self::linux::*;

#[cfg(not(windows))]
pub mod portable;
