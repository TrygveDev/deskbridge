# macbridge

Your Mac on your PC's monitor, as if it were docked. The Mac gets a virtual display at your monitor's size (mirrored on its own screen, or beside it), streamed over Tailscale (Wi-Fi) to a borderless window or fullscreen on Windows. The PC's keyboard and mouse drive the Mac, and the Mac's sound plays in the PC's headset, all with as little delay as possible. See [PLAN.md](PLAN.md) for the design and the phases.

**Status: MVP.** Video, keyboard and mouse, sound, and the virtual display are built. The Windows app is tested end to end with the test sender; the Mac side compiles but hasn't been run on a real Mac yet, so expect rough edges there.

## Run it

You need a Mac (Apple silicon, macOS 13 or later) and a Windows 10/11 PC with a GPU that decodes HEVC. Both need Rust (`rustup`), and Tailscale on and signed in to the same tailnet.

### On the Mac

1. Install Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`
2. Get the code and build and run the host:

   ```sh
   git clone https://github.com/TrygveDev/macbridge
   cd macbridge
   cargo run --release -p host-mac
   ```

3. The first time, macOS asks for two permissions for your terminal. Allow both, then run the host again:
   - **Screen Recording** (picture and sound): System Settings › Privacy & Security › Screen & System Audio Recording.
   - **Accessibility** (keyboard and mouse from the PC): System Settings › Privacy & Security › Accessibility.
4. Keyboard: the host types what's printed on a Norwegian PC keyboard (Windows' layout, AltGr symbols included), whatever the Mac's input source; leave the Mac on Norwegian so letters like å ø æ match. Shortcuts with ⌘, ⌃ or ⌥ go by key position. For another PC layout, set the Mac's input source to match it and run the host with `--pc-keyboard mac` (keys are then sent by position only).
5. Wi-Fi: while the PC is connected, the host switches off AWDL, the Wi-Fi link behind AirDrop, Handoff, Universal Control and Sidecar, and switches it back on when the PC leaves or the host exits. If you use one of those while connected (open AirDrop, say), macOS switches AWDL back on and the host lets it be, until it has sent nothing for a minute; the picture may stutter meanwhile. With AWDL on, the Mac's Wi-Fi leaves the network's channel about twice a second, and the PC loses frames and stutters. Switching it needs root, so allow exactly that once:

   ```sh
   echo "$USER ALL=(root) NOPASSWD: /sbin/ifconfig awdl0 down, /sbin/ifconfig awdl0 up" | sudo tee /etc/sudoers.d/macbridge-awdl && sudo chmod 440 /etc/sudoers.d/macbridge-awdl
   ```

   `--keep-awdl` leaves AWDL alone. To undo the rule: `sudo rm /etc/sudoers.d/macbridge-awdl`.

It listens on the Mac's Tailscale address (port 47900), so only your own devices can reach it. It only captures while the PC is connected.

When the PC connects, macOS gets a new display, "macbridge", beside the built-in one. Drag it where you want it, or make it the main display, in System Settings › Displays; macOS remembers this. The display goes away 15 seconds after the PC disconnects.

### On the PC

```sh
cargo run --release -p client-win
```

That runs `macbridge.exe`. Click the gear and pick your Mac from the list of Tailscale devices. It connects, and remembers the Mac for next time.

## Using it

While the picture streams, the mouse and keyboard belong to the Mac:
- **Mouse:** the pointer over the picture is the Mac's pointer, in the Mac's shape, moved by Windows itself, so it never lags.
- **Keyboard:** goes to the Mac whenever the macbridge window is active, including ⊞, Alt+Tab and Ctrl+Esc. Volume and media keys stay with Windows, since the sound plays here.
- **Modifiers:** by default they sit where a Mac keyboard has them: Alt (next to the space bar) is ⌘, ⊞ is ⌥, Ctrl is ⌃. Alt+Tab is ⌘+Tab. You can switch to ⊞ = ⌘ under the gear.
- **Window:** the outer edge of the window (a thin band, where the pointer turns into a four-way arrow) moves it; the corners resize it, keeping the picture's shape. The rest of the picture is the Mac's. Not in fullscreen.
- **Leaving:** click another window, or minimize. The Mac lets go of every key and button when macbridge loses focus.
- **Copy and paste:** text copied on either side can be pasted on the other while connected (⌘C on the Mac, Ctrl+C on the PC). Only text, up to 4 MB, and only what's copied after connecting. Passwords that a password manager marks as secret stay where they were copied, on either side. Turn it off under the gear (**Share the clipboard**).

**The controls** come up when you rest the pointer on the window's bottom edge, or press Ctrl+Alt+Shift+M:

| Control | What it does |
| --- | --- |
| ═ | Drag to move the window. Not in fullscreen. |
| ● name · ms | The connection. Green is direct; amber is connecting, or going through a Tailscale relay (slower); red is not connected. The number is the network round trip. |
| `2560×1440 · 120 ˄` | **Resolution menu.** At the top, how the Mac's own screen relates to this one: **Mirror** (both show the same), **Extend** (a second screen beside the Mac's), or **Extend, main here** (menu bar and Dock on the PC). Below, the size: 2560×1440 (60, 120 or 240 Hz, or HiDPI for sharper text), 1920×1080 or 4K, or the Mac's built-in screen at its own size. Both change live, and the window keeps the picture's shape when you resize it. |
| `60 Mbps · HEVC ˄` | Bitrate (20–200 Mbps) and codec (HEVC, or H.264 if HEVC stutters). |
| STATS | Frame rate, latency, round trip, decode time, bitrate, lost/repaired frames, and the sound buffer. |
| ⚙ | Which Mac, open in fullscreen, keyboard layout, sound on/off, and muting the Mac's speakers. |
| – ⤢ ✕ | Minimize, fullscreen, and close. |

**Shortcuts:** Ctrl+Alt+Shift+F toggles fullscreen, +M shows the controls, and +S toggles stats.

Settings are saved in `%APPDATA%\macbridge\settings.json`.

## Testing without the Mac

`test-sender` stands in for the Mac. It streams an ffmpeg (NVENC) test pattern, or the desktop, using the same protocol. It also sends a pointer image and a short beep every second, and prints the keyboard and mouse input it receives:

```sh
cargo run -p test-sender -- --bind 127.0.0.1:47900 [--loss 2] [--bottleneck 80:48] [--clipboard FILE] [--source desktop]
cargo run -p client-win -- --host 127.0.0.1 --stats [--stats-log]
```

`--loss 2` drops 2% of video packets at random, to watch the error correction work. `--bottleneck 80:48` sends video through a simulated 80 Mbps link with a 48 KB queue, like a weak Wi-Fi uplink, to watch the pacing adapt. `--clipboard FILE` sends that file's text to the PC's clipboard 2 s after it connects, and the sender logs text copied on the PC. `--stats-log` prints a line of numbers a second (frames, latency average and worst, decode, round trip, bitrate, lost, repaired, keyframe requests).

## How it works

- **Mac (`crates/host-mac`):**
  - A `CGVirtualDisplay` at the PC monitor's size, which the Mac's own screen mirrors or sits beside.
  - ScreenCaptureKit captures it as NV12 frames, which go straight into the VideoToolbox hardware encoder. The encoder runs in real time, with no B-frames, low-latency rate control and keyframes on request.
  - The Mac's sound comes from the same capture, as 16-bit PCM.
  - The PC's input is replayed as Quartz events.
  - The pointer's shape is read with `NSCursor`.
- **Protocol (`crates/proto`):**
  - Each frame is split into ≤1200-byte datagrams (to fit Tailscale's MTU) with Reed–Solomon parity.
  - Nothing is retransmitted: after a loss, the client waits for a keyframe and asks for one.
  - Clock sync gives the true capture-to-screen latency.
- **PC (`crates/client-win`):**
  - A low-level keyboard hook and the window procedure send input the moment it happens.
  - Sound plays through WASAPI from an adaptive jitter buffer, which keeps only a few ms queued.
  - The Windows HEVC decoder runs on the RTX GPU (DXVA, low-latency mode).
  - A D3D11 video processor converts each frame and fits it to the window.
  - Output goes to a DirectComposition swap chain under the gpui controls, presented the moment it's decoded.

Measured on an RTX 5080 PC (test sender over loopback, 2560×1440 @ 120):
- 120 fps, with 0.2 ms decode.
- ~1.5–2 ms from encoded frame to screen.
- 1–4 ms of sound buffered.
- With 2% simulated packet loss, 958 of 960 damaged frames were repaired from parity.

## If something's off on the Mac

- **Stutters and "Lost" rising on Wi-Fi, even at a low bitrate:** AWDL is probably on. Check that the host printed "AWDL off while streaming"; if it says it couldn't, add the sudo rule above.

- **Keys or clicks do nothing:** Accessibility isn't allowed for the app running the host (your terminal). Allow it and restart the host.
- **Only the Mac's own size is offered:** the host prints why. macOS may have refused the virtual display.
- **Only the desktop shows, no windows:** the screens are side by side (Extend), so the windows are on the Mac's own screen. Pick **Mirror** in the resolution menu, or drag the windows across. If Mirror doesn't take, the host prints why.
- **The pointer lags like the picture:** this macOS doesn't share the pointer's shape, so the Mac draws it into the video. `--video-cursor` forces this mode.
- **No sound on the PC with "Mute the Mac's speakers" on:** turn that switch off (and please open an issue). Capture should take the sound before the mute, but that's unverified on macOS 27.
- **Black picture, or it freezes after fast motion, with "Lost" rising in the stats:** the Mac sends video faster than its Wi-Fi uplink or Tailscale takes it. The host slows down by itself when frames are lost (it prints `frames lost: pacing video at … Mbps`) and speeds up again slowly. To pin the pace instead, start the host with `MACBRIDGE_PACE_MBPS=60`, for example.
- **Wrong characters:** the host assumes a Norwegian PC keyboard. With another one, set the Mac's input source to the PC keyboard's layout and run the host with `--pc-keyboard mac`. On an ANSI (US) keyboard, the key left of 1 may come out swapped with the § key.

## License

MIT. See [LICENSE](LICENSE). Issues and pull requests are welcome.
