//! "Open Deskbridge when I sign in", so a computer you want to reach is always ready: the
//! Run key on Windows, a LaunchAgent on macOS, an autostart entry on Linux. It starts
//! minimized (`--minimized`).

use std::path::PathBuf;

/// The flag the autostart entry passes.
pub const FLAG: &str = "--minimized";

fn exe() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

#[cfg(windows)]
mod imp {
    use std::process::Command;

    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    fn reg() -> Command {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("reg");
        c.creation_flags(0x0800_0000); // no console window
        c
    }

    pub fn enabled() -> bool {
        reg().args(["query", KEY, "/v", "Deskbridge"]).output().is_ok_and(|o| o.status.success())
    }

    pub fn set(on: bool) -> Result<(), String> {
        let ok = if on {
            let exe = super::exe().ok_or("can't find Deskbridge's path")?;
            let value = format!("\"{}\" {}", exe.display(), super::FLAG);
            reg().args(["add", KEY, "/v", "Deskbridge", "/t", "REG_SZ", "/d", &value, "/f"]).output()
        } else {
            reg().args(["delete", KEY, "/v", "Deskbridge", "/f"]).output()
        };
        match ok {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::PathBuf;

    fn plist() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/LaunchAgents/io.github.trygvedev.deskbridge.plist"))
    }

    pub fn enabled() -> bool {
        plist().is_some_and(|p| p.exists())
    }

    pub fn set(on: bool) -> Result<(), String> {
        let path = plist().ok_or("no home folder")?;
        if !on {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let exe = super::exe().ok_or("can't find Deskbridge's path")?;
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>io.github.trygvedev.deskbridge</string>
    <key>ProgramArguments</key><array><string>{}</string><string>{}</string></array>
    <key>RunAtLoad</key><true/>
    <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
            exe.display(),
            super::FLAG
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, xml).map_err(|e| e.to_string())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use std::path::PathBuf;

    fn entry() -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
        Some(config.join("autostart/deskbridge.desktop"))
    }

    pub fn enabled() -> bool {
        entry().is_some_and(|p| p.exists())
    }

    pub fn set(on: bool) -> Result<(), String> {
        let path = entry().ok_or("no home folder")?;
        if !on {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let exe = super::exe().ok_or("can't find Deskbridge's path")?;
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=Deskbridge\nExec=\"{}\" {}\nIcon=deskbridge\nX-GNOME-Autostart-enabled=true\n",
            exe.display(),
            super::FLAG
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, desktop).map_err(|e| e.to_string())
    }
}

pub use imp::{enabled, set};

#[cfg(test)]
mod tests {
    /// Writes the real autostart entry: run only when asked (DESKBRIDGE_TEST_AUTOSTART=1).
    #[test]
    fn switches_on_and_off() {
        if std::env::var_os("DESKBRIDGE_TEST_AUTOSTART").is_none() {
            return;
        }
        let before = super::enabled();
        super::set(true).unwrap();
        assert!(super::enabled());
        super::set(false).unwrap();
        assert!(!super::enabled());
        if before {
            super::set(true).unwrap();
        }
    }
}
