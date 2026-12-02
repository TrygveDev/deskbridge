//! What Tailscale knows: the devices on the tailnet (for picking the Mac) and whether the Mac is
//! reached directly or through a relay (a relay adds tens of ms: worth a warning).

use std::net::IpAddr;
use std::os::windows::process::CommandExt;
use std::process::Command;

use anyhow::{Context, Result};

use crate::state::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub name: String,
    /// MagicDNS name, without the trailing dot.
    pub dns: String,
    pub os: String,
    pub online: bool,
    pub ips: Vec<IpAddr>,
    /// Reached peer to peer (else through `relay`).
    pub direct: bool,
    pub relay: String,
}

impl Peer {
    /// The name to connect by: the short MagicDNS name.
    pub fn host(&self) -> String {
        self.dns.split('.').next().filter(|s| !s.is_empty()).unwrap_or(&self.name).to_string()
    }
}

const NO_WINDOW: u32 = 0x0800_0000;

fn cli() -> Command {
    let installed = std::path::Path::new(r"C:\Program Files\Tailscale\tailscale.exe");
    let mut c = Command::new(if installed.exists() { installed.as_os_str() } else { "tailscale".as_ref() });
    c.creation_flags(NO_WINDOW);
    c
}

/// The other devices on the tailnet, Macs first, then online ones, by name.
pub fn peers() -> Result<Vec<Peer>> {
    let out = cli().args(["status", "--json"]).output().context("couldn't run tailscale")?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).context("tailscale status")?;
    let mut peers: Vec<Peer> = json
        .get("Peer")
        .and_then(|p| p.as_object())
        .map(|m| m.values().map(parse_peer).collect())
        .unwrap_or_default();
    peers.sort_by_key(|p| (p.os != "macOS", !p.online, p.name.to_lowercase()));
    Ok(peers)
}

fn parse_peer(v: &serde_json::Value) -> Peer {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
    Peer {
        name: s("HostName"),
        dns: s("DNSName").trim_end_matches('.').to_string(),
        os: s("OS"),
        online: v.get("Online").and_then(|x| x.as_bool()).unwrap_or(false),
        ips: v
            .get("TailscaleIPs")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|i| i.as_str()?.parse().ok()).collect())
            .unwrap_or_default(),
        direct: !s("CurAddr").is_empty(),
        relay: s("Relay"),
    }
}

/// Whether an address is a Tailscale one (100.64.0.0/10, fd7a:115c:a1e0::/48).
pub fn is_tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..128).contains(&o[1])
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// How the Mac at `ip` is reached.
pub fn path_to(ip: IpAddr, peers: &[Peer]) -> Path {
    if !is_tailnet(ip) {
        return Path::Local;
    }
    match peers.iter().find(|p| p.ips.contains(&ip)) {
        Some(p) if p.direct => Path::Direct,
        Some(p) if !p.relay.is_empty() => Path::Relay(p.relay.clone()),
        _ => Path::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_status_json() {
        let json = r#"{"Peer":{"nodekey:a":{"HostName":"Example-MacBook-Air","DNSName":"macbook-air.tail1234.ts.net.",
            "OS":"macOS","Online":true,"TailscaleIPs":["100.101.102.103","fd7a:115c:a1e0::1"],"CurAddr":"192.168.1.20:41641","Relay":"ams"},
            "nodekey:b":{"HostName":"phone","DNSName":"phone.tail1234.ts.net.","OS":"iOS","Online":false,
            "TailscaleIPs":["100.70.0.2"],"CurAddr":"","Relay":"fra"}}}"#;
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let peers: Vec<Peer> = v["Peer"].as_object().unwrap().values().map(parse_peer).collect();
        let mac = peers.iter().find(|p| p.os == "macOS").unwrap();
        assert_eq!(mac.host(), "macbook-air");
        assert_eq!(path_to("100.101.102.103".parse().unwrap(), &peers), Path::Direct);
        assert_eq!(path_to("100.70.0.2".parse().unwrap(), &peers), Path::Relay("fra".into()));
        assert_eq!(path_to("127.0.0.1".parse().unwrap(), &peers), Path::Local);
    }
}
