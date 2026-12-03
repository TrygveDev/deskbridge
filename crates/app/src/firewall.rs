//! Windows Firewall: others on the tailnet reach this computer's sharing only if the firewall
//! lets Deskbridge receive. Windows asks the first time it listens, but that question is easy
//! to dismiss, and dismissing it adds a rule that blocks Deskbridge. So the app checks, and
//! offers to add one rule itself: inbound UDP to this deskbridge.exe from Tailscale addresses
//! only. Other OSes: nothing to do.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Firewall {
    Allowed,
    /// No rule yet: Windows will ask, or block quietly.
    Missing,
    /// A rule blocks Deskbridge (the question was dismissed once).
    Blocked,
}

#[cfg(windows)]
fn powershell(script: &str) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &base64(&utf16)])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

#[cfg(windows)]
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(windows)]
fn exe() -> Option<String> {
    Some(std::env::current_exe().ok()?.to_string_lossy().replace('\'', "''"))
}

/// Looks at the firewall's rules for this deskbridge.exe (about a second; call it off the UI
/// thread). None when it can't tell.
#[cfg(windows)]
pub fn check() -> Option<Firewall> {
    let script = format!(
        "$r = Get-NetFirewallApplicationFilter -Program '{}' -ErrorAction SilentlyContinue | Get-NetFirewallRule | \
         Where-Object {{ $_.Enabled -eq 'True' -and $_.Direction -eq 'Inbound' }}\n\
         if ($r | Where-Object {{ $_.Action -eq 'Block' }}) {{ 'blocked' }} \
         elseif ($r | Where-Object {{ $_.Action -eq 'Allow' -and ($_.Profile -eq 'Any' -or $_.Profile -match 'Private') }}) {{ 'allowed' }} \
         else {{ 'missing' }}",
        exe()?
    );
    let out = powershell(&script).ok()?;
    match String::from_utf8_lossy(&out.stdout).trim() {
        "allowed" => Some(Firewall::Allowed),
        "blocked" => Some(Firewall::Blocked),
        "missing" => Some(Firewall::Missing),
        _ => None,
    }
}

/// Adds the rule (Windows asks for an administrator's OK), removing rules that block
/// Deskbridge. Blocks until done.
#[cfg(windows)]
pub fn allow() -> Result<(), String> {
    let exe = exe().ok_or("Couldn't find Deskbridge's own path")?;
    let inner = format!(
        "$p = '{exe}'\n\
         Get-NetFirewallApplicationFilter -Program $p -ErrorAction SilentlyContinue | Get-NetFirewallRule | \
           Where-Object {{ $_.Direction -eq 'Inbound' -and $_.Action -eq 'Block' }} | Remove-NetFirewallRule\n\
         Remove-NetFirewallRule -DisplayName 'Deskbridge' -ErrorAction SilentlyContinue\n\
         New-NetFirewallRule -DisplayName 'Deskbridge' -Description 'Lets your devices on Tailscale connect to Deskbridge.' \
           -Direction Inbound -Action Allow -Program $p -Protocol UDP -Profile Any \
           -RemoteAddress 100.64.0.0/10,fd7a:115c:a1e0::/48 | Out-Null"
    );
    let utf16: Vec<u8> = inner.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let outer = format!(
        "try {{ $p = Start-Process powershell -Verb RunAs -Wait -PassThru -WindowStyle Hidden \
         -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand','{}'; exit $p.ExitCode }} catch {{ exit 1223 }}",
        base64(&utf16)
    );
    let out = powershell(&outer).map_err(|e| format!("Couldn't ask Windows ({e})"))?;
    match out.status.code() {
        Some(0) => Ok(()),
        Some(1223) => Err("Windows didn't get an administrator's OK, so nothing changed.".into()),
        _ => Err("Windows Firewall didn't take the rule.".into()),
    }
}

#[cfg(not(windows))]
pub fn check() -> Option<Firewall> {
    Some(Firewall::Allowed)
}

#[cfg(not(windows))]
pub fn allow() -> Result<(), String> {
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64(b"foobar"), "Zm9vYmFy");
    }

    /// Reads the real firewall (read-only): this test binary has no rule.
    #[test]
    #[ignore]
    fn check_reads_the_firewall() {
        let t = std::time::Instant::now();
        let got = super::check();
        eprintln!("{got:?} in {:?}", t.elapsed());
        assert_eq!(got, Some(super::Firewall::Missing));
    }
}
