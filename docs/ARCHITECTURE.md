# How Deskbridge works

Deskbridge streams one computer's screen and sound to another and sends the keyboard and mouse back, over [Tailscale](https://tailscale.com). It is written in Rust. The UI uses [gpui](https://www.gpui.rs), the UI framework from the Zed editor. The design goal is latency, before features: it should feel like the other computer is plugged into your monitor.

```
 ┌──────────────── sharing computer (host) ───────────────┐                ┌──────────────── viewing computer ────────────────┐
 │ screen ─► capture (ScreenCaptureKit / Desktop Dupl.)   │                │                                                    │
 │        ─► hardware encoder (VideoToolbox / Media Fdn.) ─┼─ video ───────►│ reassembly + FEC ─► hardware decoder ─► screen     │
 │ system sound ─► 48 kHz PCM ────────────────────────────┼─ sound ───────►│ jitter buffer ─► speakers / headset               │
 │ pointer shape ─────────────────────────────────────────┼─ cursor ──────►│ the local pointer takes the remote shape          │
 │ clipboard ◄────────────────────────────────────────────┼─ clipboard ◄──►│ clipboard                                         │
 │ injected keyboard & mouse ◄────────────────────────────┼─ input ◄───────┤ keyboard hook / events (HID usages)              │
 │ approval gate ◄── Tailscale whois ─────────────────────┼─ hello ◄───────┤ name, OS                                        │
 └────────────────────────────────────────────────────────┘   one UDP port └────────────────────────────────────────────────────┘
                                                        over Tailscale (WireGuard)
```

## The app

One binary, `deskbridge`, on every OS:

- **`deskbridge`** is the app. It shows the welcome steps, the home window (this computer, and your tailnet's computers to connect to), the "allow?" question, and the banner while someone is viewing. When **Allow remote control** is on, it also runs the sharing service.
- **`deskbridge --view NAME`** is a viewer window for one computer. The app starts one process per connection. Each viewer is isolated, and closing its window ends its session completely.

```
crates/proto          the wire protocol: datagrams, FEC, sessions, clock sync, key codes (no platform code)
crates/app/src
  main.rs             picks app or viewer
  shell/              the app's windows: onboarding, home, approval, banner
  host/               the sharing service and its approval gate
    macos/            ScreenCaptureKit, VideoToolbox, CGVirtualDisplay, Quartz events
    windows/          Desktop Duplication, Media Foundation, SendInput, WASAPI loopback
  viewer/             the viewer window, network thread, input mapping, shared state
  platform/           per-OS viewer parts: decode, present, sound, keyboard, clipboard
    windows/          Media Foundation (DXVA) → D3D11 → DirectComposition, WASAPI, low-level hook
    macos/            VideoToolbox → CVPixelBuffer → gpui surface, CoreAudio, event monitor
    linux/            OpenH264 → gpui image, ALSA
  tailscale.rs        status, peers, whois, from Tailscale's CLI
tools/test-sender     a fake host: streams an ffmpeg test pattern, simulates loss and narrow links
```

## Security model

Deskbridge has no accounts, servers, pairing codes or encryption of its own. That is deliberate.

- **Only your tailnet can reach it.** The sharing service listens on the computer's Tailscale address and nowhere else. Tailscale (WireGuard) encrypts and authenticates every packet between your devices.
- **Tailscale says who is asking.** A viewer's hello carries a name, but names can be anything. The host asks Tailscale (`tailscale whois`) which device and which user is behind the sender's address. The approval prompt shows that answer, which can't be faked.
- **You decide.** Every new viewer is held at a "waiting" state until the person at the computer answers **Allow**, **Always allow** or **Deny**. If nobody answers, it is denied after 60 seconds. **Always allow** trusts that device by its Tailscale node ID, so renaming it doesn't matter. You can remove trust in the home window.
- **You can see it and stop it.** While someone is viewing, a banner says who, with a **Disconnect** button.
- On macOS, the OS adds its own gates: Screen Recording and Accessibility must be granted to Deskbridge.

## Protocol

Everything travels as UDP datagrams of at most 1200 bytes, below Tailscale's 1280-byte MTU so nothing fragments. The first byte says what the datagram is: video, sound, or a control message. The protocol is versioned (currently 5); a mismatch is answered with a clear "update the app" message.

**Session.** The viewer says `Hello` twice a second (codec, bitrate, wanted mode, its name and OS) until the host answers. The host answers `Waiting` while its user is asked, or `StreamStart` (codec, mode, the host's name and OS) and `Modes`. A heartbeat every 500 ms keeps the session alive. Three seconds of silence ends it, and the viewer reconnects by itself. A restarted host answers a stranger's heartbeat with `Bye`, so viewers say hello again at once instead of waiting.

**Video.** Each encoded frame (Annex B) is cut into 1150-byte shards, and Reed–Solomon parity shards (10%) are added, so a lost datagram or two is rebuilt rather than retransmitted. The viewer shows only complete frames. After a loss it asks for a keyframe and drops frames until one arrives, so it never shows a corrupted picture.

**Pacing.** A frame sent as one burst overflows a queue somewhere: the sender's network stack, Tailscale's tunnel, or the Wi-Fi. So the host paces video with a token bucket. The rate adapts:
- It starts at 120 Mbps and drops 30% whenever the viewer asks for a keyframe again, which means something was lost.
- It climbs 10% per calm second, but only back to 85% of the rate that lost frames, then 1% per second.
- It forgets that ceiling after 30 seconds without loss.

See [the pacing chart](charts/pacing.svg).

**Encoding.** The host encodes only the newest captured frame and drops ones that waited: "latest frame wins". Under heavy motion, the picture stays current instead of falling behind.

**Sound.** Raw 16-bit 48 kHz stereo in 2.5 ms chunks. Each datagram also carries the previous chunk, so a single loss costs nothing. The viewer's jitter buffer starts at 15 ms and adapts to the network: it grows after an underrun and trims itself when it has been steady.

**Input.** Keys travel as USB HID usages, which name the physical key rather than the character, so any OS can drive any other. Each side maps its own codes (Windows scan codes, macOS virtual key codes, Linux evdev codes) through the tables in `proto::keys`. Between a Mac and a PC, modifiers can sit where the other side's keyboard has them: ⌘ on Alt from a PC, Ctrl on ⌘ from a Mac.

Keys and buttons are numbered and resent every 20 ms until acknowledged, so nothing is lost or repeated. Mouse moves are absolute positions, as fractions of the picture: the newest wins, and a lost one doesn't matter.

**Pointer.** The host sends the pointer's *shape*, and the viewer's own OS pointer takes it on, so moving the mouse never waits for the network.

**Clipboard.** Copied text is compressed and sent in 1 KB chunks, resent until acknowledged, up to 4 MB. Each side skips items that password managers mark as private, and neither side echoes back what it just received.

**Clocks.** Pings measure the round trip and the offset between the two computers' clocks. That turns each frame's capture time on the host into a capture-to-screen latency on the viewer: the "Latency" in the stats overlay.

## Per-OS notes

- **macOS host.** For a viewer whose monitor isn't the Mac's shape, the host creates a virtual display at the viewer's monitor size (CGVirtualDisplay, the API that DeskPad and BetterDisplay use). The Mac's own screen mirrors it, or it extends the desktop, optionally as the main display. While streaming it switches AWDL (the AirDrop/Handoff radio) off, because AWDL periodically pulls the Wi-Fi radio off-channel: [chart](charts/awdl-summary.svg). It switches AWDL back on afterwards, or when you use AirDrop.
- **Windows host.** Captures with Desktop Duplication, encodes with the GPU's Media Foundation encoder, and injects input with SendInput. Windows doesn't let it control elevated windows or the UAC/lock screen.
- **Windows viewer.** Decoded frames are drawn by a DirectComposition swap chain beneath gpui's layer, without waiting for vsync. A low-level keyboard hook sends ⊞, Alt+Tab and the like to the other computer while the viewer is in front.
- **Linux viewer.** Decodes H.264 with OpenH264, in software. Sharing a Linux computer, which needs Wayland screen-capture portals, is planned.

## Testing without two computers

`tools/test-sender` stands in for a host. It streams an ffmpeg test pattern (NVENC), logs the input it receives, and can simulate loss (`--loss 2`), a narrow link (`--bottleneck 80:48`) and a clipboard (`--clipboard FILE`). The viewer's `--stats-log` prints one line of measurements per second.
