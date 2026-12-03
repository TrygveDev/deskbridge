# macbridge: plan

**Goal:** Use the Mac from the Windows PC as if it were docked to the PC's monitor.
- The Mac desktop shows on the PC monitor, with no switching of monitor inputs.
- The PC's keyboard and mouse control the Mac, and the pointer feels instant.
- The Mac's sound plays through the PC headset.
- It runs over Wi-Fi via Tailscale.

**Hardware**
- Mac: MacBook Air 13" M5 (2026), 24 GB, macOS 27.2.1, on Wi-Fi.
- PC: RTX 5080, on Ethernet to the router; Tailscale on both machines.
- Target monitor: 2560×1440 @ 240 Hz.

**Decisions**
- Wireless only (the Mac on Wi-Fi). No capture-card mode.
- Tailscale is a hard dependency: it does the encryption, authentication and addressing.
- The Windows app is new, written in Rust with gpui. Its UI follows the user's Passthru app (`Documents\GitHub\passthru`) as a *reference*; its code isn't copied.
- The Mac app is a Rust command-line agent at first (a menu-bar app later).

```
 ┌──────────── Mac (host) ────────────┐   Tailscale (WireGuard, UDP)  ┌────────── Windows PC (client) ──────────┐
 │ display ─► ScreenCaptureKit (NV12) │                               │ gpui window: controls pill + menus     │
 │        ─► VideoToolbox HEVC (HW)  ─┼──── video (FEC'd shards) ────►│ Media Foundation HEVC (DXVA, RTX 5080) │
 │ ScreenCaptureKit audio ────────────┼──── audio (PCM/Opus) ────────►│ D3D11 video processor ─► DComp swap    │
 │ cursor image + pos ────────────────┼──── cursor ──────────────────►│ Windows HW cursor shows Mac's cursor   │
 │ CGEventPost ◄──────────────────────┼──── input ───────────────────┤ low-level hooks / Raw Input            │
 │ mode changes (resolution, fps) ◄───┼──── control ─────────────────┤ mode menu                              │
 └────────────────────────────────────┘                               └────────────────────────────────────────┘
```

## Repo layout

```
crates/proto        wire format, shards + Reed–Solomon FEC, control messages, Annex B helpers,
                    clock sync, host session (shared by the Mac host and the test sender)
crates/host-mac     ScreenCaptureKit capture, VideoToolbox encode, (later) audio, input, virtual display
crates/client-win   the Windows app: gpui UI, network thread, decoder + presenter
tools/test-sender   a fake host for Windows: streams ffmpeg (NVENC) output, to test the client without the Mac
```

## Windows app UI (in Passthru's style)

- A borderless window, or fullscreen on a chosen monitor. The video is a DirectComposition swap chain under gpui's transparent layer.
- A dark, rounded **controls pill** at the bottom slides in on a spring and hides when idle. While you're controlling the Mac, it only appears from a hotkey or the bottom edge, so it doesn't pop up while you work.
- The pill holds:
  - **Connection chip:** `WI-FI | 18 ms`, and `RELAY` in red if Tailscale isn't connecting directly.
  - **Mode menu (resolution change):** e.g. `2560×1440 · 120`. It opens upward and lists the modes the Mac offers; picking one changes the Mac's stream (later, its virtual display) live.
  - **Bitrate/quality chip** (Auto / 30 / 60 / 100 Mbps).
  - **Stats chip** (FPS / latency overlay).
  - **Sound** (mute and volume).
  - **Settings gear:** start with Windows, open fullscreen, which monitor, key mapping (Win↔Cmd).
  - **Fullscreen** and **close**.
- Keys: `F11` fullscreen, `Ctrl+Alt+M` releases or captures the keyboard and mouse.

## The low-latency choices

1. **Hardware cursor:** the Mac sends its cursor *image*, and Windows draws it as the real pointer, so mouse movement has no network delay. Mouse positions are sent as absolute Mac coordinates, so the two can't drift.
2. **1:1 pixels:** the Mac renders at exactly the monitor's size (in phase 4 via a virtual display).
3. **Zero-copy capture → encode:** ScreenCaptureKit's NV12 IOSurfaces go straight into VideoToolbox. Encoder settings: real-time, no B-frames, low-latency rate control, keyframes only on request.
4. **Wi-Fi resilience:**
   - Every frame is split into ≤1200-byte datagrams (to fit Tailscale's 1280 MTU), with Reed–Solomon parity.
   - Nothing is retransmitted. If a frame is lost, the client freezes on the last good frame and asks for a keyframe.
   - Bitrate adapts automatically. Large keyframes are paced out instead of burst.
5. **Decode and show at once:**
   - The RTX 5080 decodes via Windows' HEVC decoder in low-latency mode, straight into a D3D11 texture.
   - A video processor blits it into a flip-model swap chain, and it's presented immediately.
   - When several frames are waiting, only the newest is shown.
6. **Audio:** 48 kHz PCM in 5 ms packets, an adaptive jitter buffer, and WASAPI low-latency output. Opus if Wi-Fi gets tight.
7. **Threads:** real-time threads run at QoS `USER_INTERACTIVE` on the Mac and under MMCSS on Windows.

Expected latency over Wi-Fi: **~15–30 ms** for the picture. The pointer is instant.

## Phases

Phases 1–4 are built as an MVP (2026-12-02). The Windows side is tested on the PC with the test sender. The Mac side type-checks but hasn't run on the Mac yet.

1. **Video (done):** Mac capture → HEVC → Tailscale/UDP → Windows decode → the app window, with the pill, the mode menu and stats.
2. **Input (done):**
   - Keyboard by scan code through a low-level hook, so ⊞, Alt+Tab and the like reach the Mac. The layout is switchable: ⌘ on Alt (Mac order) or on ⊞.
   - Mouse moves, buttons, side buttons, wheel and drags, all sent absolutely. Keys and buttons are numbered and resent until acknowledged.
   - The Mac's pointer shape becomes the Windows cursor, so pointing has no network delay. If macOS won't share the shape, the Mac draws the pointer into the video instead.
   - Everything is let go when the window loses focus.
3. **Audio (done):** the Mac's sound from ScreenCaptureKit, sent as raw 16-bit PCM in 2.5 ms chunks, each carrying the chunk before it as a spare. On the PC, an adaptive jitter buffer feeds WASAPI. The Mac's speakers are optionally muted.
4. **Extended display (done):**
   - A `CGVirtualDisplay`: 2560×1440 at 60/120/240, HiDPI 2560×1440, 1920×1080 and 4K. The Mac's own screen mirrors it (default), or it extends the desktop, optionally as the main display. The built-in screen can also be streamed at its own size.
   - The display stays for 15 s after the PC leaves.
5. **Polish (next):**
   - Adaptive bitrate.
   - Clipboard sync.
   - Mac menu-bar agent (launchd), Windows tray, start with Windows, auto-update.
   - Media keys to the Mac (they control the PC's volume for now).

## Risks

- **macOS permissions** (Screen Recording, Accessibility): a signed app bundle keeps the grants stable.
- **`CGVirtualDisplay` is a private API:** fallback is an HDMI dummy plug (that needs an adapter on the Air).
- **Wi-Fi jitter:** that's what FEC and adaptive bitrate are for. A Tailscale DERP relay would add too much delay, so the app warns when one is used.
- **Text sharpness at 4:2:0:** test HEVC 4:4:4 (the RTX 5080 decodes it; whether the M5 encoder can is to be verified).
