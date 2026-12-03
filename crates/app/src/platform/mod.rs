//! What differs per OS for the viewer: decoding and showing the picture, playing the sound,
//! taking the keyboard and mouse, the clipboard. Each OS module offers the same items:
//!
//! - `NATIVE_INPUT`: the mouse and keys are taken natively (else the viewer uses gpui's events)
//! - `NATIVE_KEYS`: the keys are (macOS takes the keys natively but not the mouse)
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

// What gpui's events can do on their own (macOS has its own for all of it).
#[cfg(target_os = "linux")]
pub mod portable;

/// The keys are taken natively (a keyboard hook on Windows, an event monitor on macOS), so the
/// viewer doesn't also take them from gpui's events.
pub const NATIVE_KEYS: bool = cfg!(any(windows, target_os = "macos"));
