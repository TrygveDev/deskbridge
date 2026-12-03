//! Settings, kept as JSON where each OS keeps them: %APPDATA%\Deskbridge on Windows,
//! ~/Library/Application Support/Deskbridge on macOS, ~/.config/deskbridge on Linux.

use std::path::PathBuf;

use proto::{Arrangement, Codec, Mode};
use serde::{Deserialize, Serialize};

/// A device that may control this one without asking, by its Tailscale identity.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trusted {
    /// Tailscale's stable node ID: survives renames, not a reinstall.
    pub node_id: String,
    pub name: String,
    /// Its owner's Tailscale login.
    pub user: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The welcome steps are done.
    pub onboarded: bool,
    /// Others on the tailnet may ask to control this computer.
    pub sharing: bool,
    /// Devices let in without asking.
    pub trusted: Vec<Trusted>,
    /// Devices signed in to the same Tailscale account as this one are let in without asking.
    pub trust_own_devices: bool,
    /// The computer last viewed (its Tailscale name); the viewer's settings below are its.
    pub host: String,
    pub hevc: bool,
    pub bitrate_mbps: u32,
    /// The mode last picked: width, height, fps, hidpi, extended.
    pub mode: Option<(u16, u16, u16, bool, bool)>,
    /// With a mode sized for this monitor: 0 the Mac's screen mirrors it, 1 it's a second
    /// screen, 2 it's the main screen.
    pub arrangement: u8,
    /// Window position and size (logical pixels).
    pub window: Option<[f32; 4]>,
    pub start_fullscreen: bool,
    pub stats: bool,
    /// Between a Mac and a PC, modifiers where the other side's keyboard has them: ⌘ on Alt
    /// (from a PC), Ctrl on ⌘ (from a Mac).
    pub mac_keys: bool,
    /// Play the other computer's sound here, and mute its own speakers meanwhile.
    pub audio: bool,
    pub mute_mac: bool,
    /// Text copied on either side pastes on the other.
    pub clipboard: bool,
    /// Download new versions in the background (they install when you click Restart).
    pub auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            onboarded: false,
            sharing: true,
            trusted: Vec::new(),
            trust_own_devices: false,
            host: String::new(),
            hevc: true,
            bitrate_mbps: 60,
            mode: None,
            arrangement: 0,
            window: None,
            start_fullscreen: false,
            stats: false,
            mac_keys: true,
            audio: true,
            mute_mac: true,
            clipboard: true,
            auto_update: true,
        }
    }
}

/// Bitrates the quality menu offers, in Mbps. Wi-Fi 6 holds 60 comfortably.
pub const BITRATES: [u32; 6] = [20, 40, 60, 80, 120, 200];

/// Where the app keeps its files.
pub fn dir() -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(windows) {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Deskbridge"))
    } else if cfg!(target_os = "macos") {
        Some(home()?.join("Library/Application Support/Deskbridge"))
    } else {
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(home()?.join(".config")))?;
        Some(config.join("deskbridge"))
    }
}

fn path() -> Option<PathBuf> {
    Some(dir()?.join("settings.json"))
}

impl Settings {
    pub fn load() -> Settings {
        path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            // Written beside and renamed over, so a crash never leaves half a file.
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    pub fn codec(&self) -> Codec {
        if self.hevc { Codec::Hevc } else { Codec::H264 }
    }

    pub fn mode(&self) -> Option<Mode> {
        self.mode.map(|(width, height, fps, hidpi, extended)| Mode { width, height, fps, hidpi, extended })
    }

    pub fn arrangement(&self) -> Arrangement {
        Arrangement::from_u8(self.arrangement).unwrap_or_default()
    }

    pub fn set_mode(&mut self, m: Mode) {
        self.mode = Some((m.width, m.height, m.fps, m.hidpi, m.extended));
    }
}
