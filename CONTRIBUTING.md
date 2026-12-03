# Contributing to Deskbridge

Thanks for helping! Bug reports, measurements from your setup, and pull requests are all welcome.

## Building

You need Rust (stable) and, on Linux, a few system libraries:

```sh
# Ubuntu / Debian
sudo apt install pkg-config clang libasound2-dev libfontconfig-dev libfreetype-dev \
  libwayland-dev libx11-xcb-dev libxkbcommon-dev libxkbcommon-x11-dev libvulkan-dev
```

```sh
git clone https://github.com/TrygveDev/deskbridge
cd deskbridge
cargo run -p deskbridge --release          # the app
cargo test --workspace                      # the tests
```

Debug builds are optimised (the video path is too slow otherwise), so `cargo run` is fine for day-to-day work.

## Testing without a second computer

`tools/test-sender` pretends to be a sharing computer:

```sh
cargo run -p test-sender -- --bind 127.0.0.1:47900            # a test pattern (needs ffmpeg with NVENC)
cargo run -p deskbridge -- --view 127.0.0.1 --stats-log         # view it, with a line of numbers a second
```

It can also simulate packet loss (`--loss 2`), a narrow Wi-Fi uplink (`--bottleneck 80:48`) and clipboard text (`--clipboard FILE`).

`DESKBRIDGE_DEMO=1` fills the app with made-up devices (for screenshots: no real names or accounts).

## Where things are

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). In short:
- `crates/proto` is the protocol. It has no platform code, and loopback tests cover sessions end to end.
- `crates/app` is the app. Platform code lives in `host/<os>` (sharing) and `platform/<os>` (viewing).

## Pull requests

- Keep each pull request to one change, and say how you tested it (which OSes, and the numbers if it's about speed).
- `cargo test --workspace` must pass. CI builds on Windows, macOS and Ubuntu.
- Changing the wire protocol? Bump `PROTOCOL_VERSION` in `crates/proto/src/wire.rs` and add a round-trip test.
- Latency matters more than features. If a change adds delay to the video, input or sound path, say how much.

## Reporting bugs

Open an issue with your OS versions, how the two computers are connected (Wi-Fi or Ethernet, Tailscale direct or relay; the viewer's stats show it), and what happened. For performance problems, attach a few lines of `--stats-log` output.
