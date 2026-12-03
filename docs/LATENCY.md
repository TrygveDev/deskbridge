# Measuring latency: Deskbridge vs. other remote-desktop apps

Each app reports latency in its own way, if at all, and they don't measure the same thing.
To compare them fairly, `latency-probe` (in `tools/latency-probe`) measures every app the
same way, from pixels: **glass to glass**, from the moment the remote computer draws a frame
to the moment the viewing computer puts it on its screen. It knows nothing about the app
under test, so it works with TeamViewer, Parsec, Windows Remote Desktop, Chrome Remote
Desktop, RustDesk, Deskbridge or anything else that shows a remote screen.

## How it works

- **`latency-probe show`** runs on the **remote** computer (the one being viewed; Windows,
  macOS or Linux). At every display refresh it draws its clock (ms) as a large time code: a
  row of black and white blocks between two finder bars, with a CRC. Blocks are at least
  24 px and pure black on white, so the code survives scaling, blur and heavy video
  compression (`latency-probe self-test` checks this). It also answers clock pings on
  UDP 47960.
- **`latency-probe watch <remote-ip>`** runs on the **viewing** computer while the app under
  test shows the remote screen. It
  1. estimates the offset between the two clocks with NTP-style pings, keeping the sample
     with the shortest round trip of the last 10 s (it keeps pinging, so drift is followed);
  2. captures this screen as each new frame is presented (Windows: DXGI Desktop Duplication,
     which timestamps every frame with the moment it was presented);
  3. finds the time code (searching the whole screen once, then only where it was) and reads
     it on several scanlines, which must agree;
  4. takes latency = presented here − drawn there (brought onto this clock with the offset),
     once per code, when it first appears.

  It prints one line a second and a summary (samples, median, p95, min, max, mean, how many
  captured frames it could read), and with `--csv` writes every sample.

### Error bars

All of these apply equally to every app measured, so comparisons stay fair, but they set
how precise one number is:

| Source | Size | Notes |
|---|---|---|
| Viewer's refresh | +0 to 1 refresh of the viewing monitor | A frame the app hands to the compositor waits for the next composition. This is real latency, but it's quantised: at 60 Hz, ±8 ms of jitter between samples. |
| Viewer's scan-out and panel | not measured | Timestamps are when the frame is presented, not when its pixels light up (scan-out, panel response, monitor processing). Same for every app on the same monitor. |
| Remote's refresh | +0 to 1 refresh of the remote display | The code is drawn just before a refresh and becomes capturable at the next composition. A constant floor for every app. |
| Time code resolution | ±0.5 ms | The code carries whole milliseconds. |
| Clock offset | ≤ half the best round trip | Printed by `watch` (typically ±0.1 to 1 ms on a LAN). An asymmetric path biases every sample of a run equally. |
| Capture | small | If `watch` falls behind, a code may first be seen a frame late; the summary counts "frames missed". |

To see the probe's own floor, run both halves on one computer (below): what's left is
about one refresh of that display.

## Running a comparison

1. **Build** the probe on both computers (or copy the binary):
   `cargo build --release -p latency-probe` → `target/release/latency-probe`.
2. **Install the app under test** on both computers, and set it up the way you'd use it.
   For a fair comparison keep the same for every app: the remote's resolution and refresh
   rate, the viewer's window (fullscreen) and monitor, the network (same Wi-Fi/Ethernet,
   direct vs. relayed), and quality settings as comparable as the apps allow (e.g.
   "balanced" or each app's default; note what you chose).
3. **On the remote:** `latency-probe show`, then press **F** for fullscreen (or start it
   with `--fullscreen`). Allow UDP 47960 through its firewall when asked. With Windows Remote
   Desktop, start `show` from inside the RDP session, since that's the desktop being sent.
4. **On the viewer:** connect with the app under test, make its window fullscreen, and check
   the time code is visible and not covered by the app's toolbar.
5. **On the viewer, measure** for 30 s, naming the CSV after the app:

   ```
   latency-probe watch 100.101.102.103 --seconds 30 --csv docs/charts/data/parsec.csv
   ```

   Use the remote's LAN or Tailscale address; the pings go directly to it, not through
   the app. `--monitor N` picks another monitor (0 is usually the main one).
6. **Repeat** steps 3 to 5 for each app, closing the previous one first. Running each app
   two or three times, at different times, shows whether a difference is real.

`watch` currently needs **Windows** on the viewing side (it uses DXGI Desktop Duplication);
`show` runs on Windows, macOS and Linux. A macOS `watch` would need ScreenCaptureKit with
per-frame presentation timestamps; until then, view from a PC.

## Turning the CSVs into a chart

Put one CSV per app in `docs/charts/data/` (the file name is the app's label:
`deskbridge.csv`, `parsec.csv`, `teamviewer.csv`, `rdp.csv`, ...) and run

```
python docs/charts/make_charts.py
```

Besides the README's charts it draws `docs/charts/latency-comparison.svg`: one row per app,
sorted by median, with a box from p25 to p75, a tick at the median, a line from the minimum
to p95, and the numbers. Without CSVs it skips that chart; it never makes numbers up.

Each CSV row is one sample: `local_ms` (when it was presented here), `remote_code_ms` (when
it was drawn, on the remote's clock), `latency_ms`, `clock_offset_ms` and `clock_rtt_ms`.

## Checking the probe

```
latency-probe self-test
```

draws codes into images, then downscales them (×0.5, ×0.37, ×0.75), upscales them (×1.33),
blurs them (σ up to 2.5 px), compresses them like JPEG (quality down to 15) and adds noise,
and checks every one still reads back right, and that noise alone never reads as a code.

**The local loop**, on one Windows PC with no remote-desktop app at all:

```
latency-probe show --bind 127.0.0.1 --seconds 15
latency-probe watch 127.0.0.1 --seconds 5
```

(the `show` window must be visible on the watched monitor). `watch` then reads the code
straight off its own screen, so the result is the probe's floor: about one refresh. On a
240 Hz monitor it measured a median of 4.0 ms (p95 4.6, min 2.8, max 5.2 ms, 1440 samples,
100% of captured frames read).
