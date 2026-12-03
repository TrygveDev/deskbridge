//! Settings, kept in %APPDATA%\macbridge\settings.json.

use std::path::PathBuf;

use proto::{Arrangement, Codec, Mode};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Mac's Tailscale name (or an address). Empty until one is picked.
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
    /// ⌘ on the key next to the space bar (Alt), as on a Mac keyboard; else on ⊞.
    pub mac_keys: bool,
    /// Play the Mac's sound here, and mute the Mac's own speakers meanwhile.
    pub audio: bool,
    pub mute_mac: bool,
    /// Text copied on either side pastes on the other.
    pub clipboard: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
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
        }
    }
}

/// Bitrates the quality menu offers, in Mbps. Wi-Fi 6 holds 60 comfortably.
pub const BITRATES: [u32; 6] = [20, 40, 60, 80, 120, 200];

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("macbridge").join("settings.json"))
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
