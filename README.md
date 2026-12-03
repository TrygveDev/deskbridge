<div align="center">

<img src="packaging/linux/deskbridge-256.png" width="112" alt="Deskbridge icon">

# Deskbridge

**Use your other computers from this one: their screen, with your keyboard, mouse and sound.**
<br>Share a Windows PC or a Mac; connect from Windows, macOS or Linux. Over your own [Tailscale](https://tailscale.com) network, with no Deskbridge server in between.

[![CI](https://github.com/TrygveDev/deskbridge/actions/workflows/ci.yml/badge.svg)](https://github.com/TrygveDev/deskbridge/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/TrygveDev/deskbridge?include_prereleases&label=release)](https://github.com/TrygveDev/deskbridge/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux-555)

[**Download**](https://github.com/TrygveDev/deskbridge/releases/latest) · [**Step-by-step guide**](docs/GETTING-STARTED.md) · [How it works](docs/ARCHITECTURE.md) · [Contributing](CONTRIBUTING.md)

<img src="docs/images/home.png" width="860" alt="Deskbridge's home window: this computer's sharing settings on the left, the computers on your tailnet on the right">

</div>

## Why Deskbridge

Remote-desktop apps either send your screen through someone else's servers, or make you set up ports, passwords and pairing codes. Deskbridge does neither. It runs over Tailscale, the private network you may already use between your devices:
- **No accounts, no codes, no servers.** Install it on two computers that are on the same tailnet, and they find each other.
- **Feels local.** Hardware video encoding and decoding, a direct peer-to-peer connection, and your own pointer drawn by your OS (in the other computer's shape), so moving the mouse never waits for the network. Typically **under 10 ms** from the other computer's screen to yours on a good Wi-Fi network ([measurements](#performance)).
- **You're in control.** Nobody connects without your OK. Tailscale tells you exactly which device and whose it is, and a banner shows while someone is viewing.

<div align="center">
<img src="docs/images/viewer.png" width="860" alt="A viewer window with the controls along the bottom and the stats overlay, showing a test stream">
<br><sub>The viewer with its controls and stats, here playing a test stream from the same PC.</sub>
</div>

## Features

- **Any OS to any OS:** Windows, macOS and Linux can all connect to other computers. Windows PCs and Macs can be shared too (Linux sharing is coming).
- **Picture:** H.264 or HEVC, up to 4K and 240 Hz. Change the resolution live from the viewer.
  - A Mac can make a **virtual display at your monitor's size**, mirrored on its own screen or beside it.
- **Sound:** the other computer's sound plays here with a few milliseconds of buffering. Optionally its own speakers are muted.
- **Keyboard and mouse:** keys go by position, so the other computer's layout applies.
  - On Windows, ⊞, Alt+Tab and the like go to the other computer.
  - Between a Mac and a PC, ⌘ and Ctrl sit where you'd expect.
- **Clipboard:** copy on one, paste on the other, both ways. Passwords that password managers mark as private stay put.
- **Window or fullscreen,** a window that keeps the picture's shape, and controls that stay out of the way until you point at the bottom edge.
- **Built for Wi-Fi:**
  - Forward error correction repairs lost packets without waiting.
  - Adaptive pacing keeps big frames from overflowing slow uplinks.
  - On a Mac, AirDrop's radio is paused while streaming.

## Setting up

New to this, or no Tailscale yet? The [step-by-step guide](docs/GETTING-STARTED.md) walks through it in plain words. Deskbridge installs Tailscale for you.

1. **Install Deskbridge** on each computer from the [latest release](https://github.com/TrygveDev/deskbridge/releases/latest):

   | OS | Download | Notes |
   |---|---|---|
   | **Windows 10/11** | `Deskbridge-…-windows-x64-setup.exe` | SmartScreen may say "unknown publisher": **More info → Run anyway**. |
   | **macOS 13+** | `Deskbridge-…-macos-universal.dmg` | Drag to Applications. The app isn't notarized by Apple, so the first time, open it, then click **Open Anyway** in **System Settings → Privacy & Security** (macOS 14 and older: Control-click → **Open**). The first time you share, allow **Screen Recording** and **Accessibility**. |
   | **Ubuntu / Debian** | `deskbridge_…_amd64.deb` | `sudo apt install ./deskbridge_…_amd64.deb` |

2. **Open Deskbridge** and click **Set up this computer**. If Tailscale isn't there, click **Install Tailscale**: Deskbridge downloads and installs it, then opens Tailscale's sign-in. Sign in with Google, Microsoft, Apple or GitHub, using **the same account on every computer**. On a Mac, the welcome steps also ask for the two permissions sharing needs.
3. To set up the next computer, click **Email me the link** in the welcome steps, and open the link there.
4. On the computer you want to use: leave **Allow remote control** on.
5. On the computer you're sitting at: click **Connect** next to it. The other computer asks whether to let you in; click **Allow** there (or **Always allow** for your own devices).

<div align="center">
<img src="docs/images/tailscale.png" width="420" alt="The welcome step that installs Tailscale with one click and says what happens next"> <img src="docs/images/approval.png" width="420" alt="The question when someone connects: Allow, Always allow or Deny">
</div>

### Updates

Deskbridge checks GitHub Releases every few hours and downloads a new version in the background. A bar then offers **Restart to update**. Each download is checked against the release's `SHA256SUMS.txt` before it's installed, and on a Mac, a signed copy only takes an update signed by the same developer. You can turn background downloads off, or check by hand, under **Menu → Check for updates**.

- **Windows:** the installer installs for your account only (no administrator needed), so updates install silently.
- **macOS:** the new app replaces the old one where it is.
- **Ubuntu / Debian:** the system asks for your password, then `apt` installs the new package.

### In the viewer

| | |
|---|---|
| **Controls** | Rest the pointer on the bottom edge, or press **Ctrl+Alt+Shift+M**. |
| **Fullscreen** | **Ctrl+Alt+Shift+F** or F11. |
| **Stats** | **Ctrl+Alt+Shift+S**: frame rate, latency, bitrate, loss, sound buffer, and whether Tailscale is direct or relayed. |
| **Resolution** | The mode menu in the controls. On a Mac, also mirror or extend. |
| **Move / resize** | Drag the window's edge to move it, a corner to resize (the picture's shape is kept). |

## Performance

Measured between a MacBook Air (M5) on Wi-Fi (802.11ac, 5 GHz) and a Windows PC on Ethernet, over Tailscale (direct), at 2560×1440 120 Hz with HEVC, during 20 seconds of fast scrolling. "Latency" runs from the moment the Mac captures a frame to the moment the PC shows it.

<div align="center">
<img src="docs/charts/latency-wifi.svg" width="760" alt="Latency per second: about 9 ms on average with AWDL off, versus 20 to 70 ms with AWDL on">
<img src="docs/charts/awdl-summary.svg" width="760" alt="With AWDL off: 106 fps instead of 56, 8.7 ms average latency instead of 25.8, no lost frames instead of 53">
</div>

The big win was AWDL, the radio macOS uses for AirDrop and Handoff. Several times a second it takes the Wi-Fi radio to another channel, and a frame arriving at that moment is lost. Deskbridge now pauses AWDL while a Mac is being viewed, and restores it afterwards.

When the network can't keep up with a burst (a big keyframe on a slow uplink), sending the whole frame at once overflows a queue somewhere, and the frame never arrives complete. Deskbridge paces video, and adapts the pace to what gets through:

<div align="center">
<img src="docs/charts/pacing.svg" width="760" alt="On a simulated 80 Mbps link: about 2 frames per second get through with a fixed 200 Mbps burst, about 120 with adaptive pacing">
</div>

Each chart is drawn from the viewer's `--stats-log` output by [`docs/charts/make_charts.py`](docs/charts/make_charts.py).
To compare Deskbridge with other remote-desktop apps, measured the same way from pixels, see [Measuring latency](docs/LATENCY.md).

### When idle

Running in the background with sharing on and nobody connected, Deskbridge stays out of the way. On a Windows PC (RTX 5080, 240 Hz monitor), over 60 seconds each:

| Home window | CPU | Memory |
|---|---|---|
| Minimized | under 0.01% of one core (too little to measure) | 64 MB |
| Open, behind other windows | 0.03% of one core | 64 MB |

It doesn't redraw while nothing changes, and it checks Tailscale every minute instead of every few seconds while its window isn't in front. It still answers at once when someone asks to connect.

## Compared with other remote-desktop tools

<div align="center">
<img src="docs/charts/comparison.svg" width="900" alt="Comparison table: what each tool needs to connect, where the screen travels, open source, free for personal use, which OSes can be controlled">
</div>

The table is drawn from each tool's own documentation ([TeamViewer](https://www.teamviewer.com/en-us/global/support/knowledge-base/teamviewer-classic/licensing/personal-use/commercial-use-suspected), [Parsec](https://flathub.org/apps/com.parsecgaming.parsec), [Windows Remote Desktop](https://learn.microsoft.com/en-us/answers/questions/2193146/why-is-my-window-11-home-not-allowing-me-to-remote), [RustDesk](https://github.com/rustdesk/rustdesk-server)) as of December 2026. Spotted something out of date? Please open an issue.

**Latency isn't in the table on purpose.** Vendors measure latency in different ways, so their numbers can't be compared with each other. [`tools/latency-probe`](docs/LATENCY.md) measures any of these apps the same way, glass to glass, from the pixels on screen. Measured comparisons will appear here as they're run on the same computers and network.

## How it works

```
 sharing computer                                             viewing computer
 capture ─► hardware encoder ─► FEC + pacing ═══ Tailscale ═══► reassembly ─► hardware decoder ─► screen
 sound ──────────────────────────────────────═══ (WireGuard) ══► jitter buffer ─► speakers
 input ◄─ approval gate ◄─ Tailscale whois    ═══  one UDP port ◄══ keyboard & mouse (USB HID codes)
```

Deskbridge has no crypto, accounts or servers of its own. Tailscale encrypts everything and says who each device is, and the person at the shared computer decides who gets in. The protocol, the video path and the security model are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Status

Deskbridge is young. What works where:

| | Connect **from** | Be **shared** |
|---|:---:|:---:|
| **Windows 10/11** | ✅ | ✅ |
| **macOS 13+** | ✅ | ✅ |
| **Linux (Ubuntu 22.04+)** | ✅ H.264 | 🚧 planned |

Known limits:
- Windows doesn't let other apps control elevated (administrator) windows or the UAC and lock screens.
- The Linux viewer decodes in software.

## Troubleshooting

- **Stutter or freezes on Wi-Fi.** Open the stats (**Ctrl+Alt+Shift+S**).
  - If **Path** says *relay*, Tailscale couldn't connect directly. Check that both computers are on the same network, or look into [Tailscale's connection types](https://tailscale.com/kb/1257/connection-types).
  - If **Lost** keeps rising, try a lower bitrate in the controls, or 60 Hz.
- **"Waiting for … to accept".** Someone at the other computer has to click **Allow**. Trusted devices skip this.
- **Black picture from a Mac.** Allow Deskbridge under **System Settings → Privacy & Security → Screen & System Audio Recording**, then reopen it.
- **Keys or clicks do nothing on a Mac.** Allow Deskbridge under **Accessibility** in the same place.
- **Nobody can connect to a Windows PC.** If the home window says the firewall may keep others out, click **Allow through firewall**. It adds one rule for Deskbridge, limited to Tailscale addresses.

## Building from source

```sh
git clone https://github.com/TrygveDev/deskbridge && cd deskbridge
cargo run -p deskbridge --release
```

Linux needs a few `-dev` packages; see [CONTRIBUTING.md](CONTRIBUTING.md). Releases are built by GitHub Actions ([docs/RELEASING.md](docs/RELEASING.md)).

## Contributing

Issues and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). To report a security problem, see [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE). Deskbridge is not affiliated with Tailscale Inc. It uses [gpui](https://www.gpui.rs) from the Zed editor, and Cisco's [OpenH264](https://www.openh264.org) on Linux.
