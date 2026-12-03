"""Draws the README's charts as SVG from measurements (the viewer's --stats-log, one line a
second). No dependencies: plain SVG, readable on GitHub's light and dark themes.

    python docs/charts/make_charts.py

If docs/charts/data/ holds CSVs from `latency-probe watch --csv` (one per app, named after
it: deskbridge.csv, parsec.csv, ...), it also draws latency-comparison.svg from them. See
docs/LATENCY.md.
"""
import csv
from pathlib import Path

OUT = Path(__file__).resolve().parent

# MacBook Air (Wi-Fi, 802.11ac) → Windows PC (wired), Tailscale direct, 2560×1440 @ 120 Hz,
# HEVC 60 Mbps, 20 s of fast scrolling. Per second: frames shown, average latency (ms),
# worst latency (ms), lost frames.
AWDL_ON = [(100, 13.0, 75.4, 0), (58, 18.1, 73.6, 3), (68, 19.7, 84.1, 5), (59, 20.2, 79.8, 3),
           (66, 21.4, 106.7, 2), (37, 42.0, 111.2, 3), (36, 39.8, 76.1, 4), (66, 19.5, 74.1, 1),
           (71, 19.3, 78.6, 2), (39, 35.5, 79.9, 0), (47, 26.4, 76.5, 6), (83, 14.9, 77.8, 0),
           (30, 43.4, 75.7, 2), (100, 15.2, 86.4, 0), (61, 21.1, 82.3, 0), (7, 73.9, 105.2, 7),
           (44, 22.9, 82.9, 0), (28, 43.4, 129.3, 10), (62, 20.1, 85.1, 2), (63, 29.0, 77.9, 3)]
AWDL_OFF = [(108, 8.4, 15.2, 0), (103, 8.6, 13.9, 0), (109, 9.0, 13.3, 0), (101, 8.5, 14.4, 0),
            (109, 9.1, 23.4, 0), (99, 8.7, 16.4, 0), (109, 8.4, 15.1, 0), (107, 8.8, 14.6, 0),
            (108, 8.5, 15.0, 0), (107, 8.4, 13.4, 0), (109, 8.2, 12.8, 0), (101, 8.7, 18.0, 0),
            (109, 8.8, 14.3, 0), (103, 9.2, 14.9, 0), (107, 9.0, 15.2, 0), (109, 8.6, 14.0, 0),
            (111, 8.4, 13.3, 0), (94, 8.7, 13.9, 0), (107, 8.5, 13.4, 0), (107, 8.4, 13.0, 0)]

# Test sender through a simulated 80 Mbps link with a 48 KB queue (a weak Wi-Fi uplink):
# frames shown per second, pacing fixed at 200 Mbps vs adaptive.
FIXED = [2, 2, 2, 2, 0, 0, 2, 2, 2, 2, 2, 3, 2, 2]
ADAPTIVE = [53, 121, 91, 113, 119, 120, 120, 120, 121, 120, 120, 72, 121, 121]

BLUE, VIOLET, AMBER, RED, GREY = "#4f8cff", "#7c4dff", "#f5a524", "#ef4444", "#8a93a3"
FONT = "font-family='-apple-system, Segoe UI, Helvetica, Arial, sans-serif'"


def chart(name, title, subtitle, series, y_max, y_label, x_label, y_ticks, width=760, height=360):
    """`series`: (label, colour, values, dashed)."""
    left, right, top, bottom = 64, 24, 96, 52
    pw, ph = width - left - right, height - top - bottom
    n = max(len(v) for _, _, v, _ in series)
    x = lambda i: left + pw * i / max(n - 1, 1)
    y = lambda v: top + ph * (1 - min(v, y_max) / y_max)
    parts = [
        f"<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}' viewBox='0 0 {width} {height}' {FONT}>",
        f"<rect x='0.5' y='0.5' width='{width-1}' height='{height-1}' rx='14' fill='#ffffff' stroke='#e3e6ec'/>",
        f"<text x='{left}' y='32' font-size='17' font-weight='600' fill='#111827'>{title}</text>",
        f"<text x='{left}' y='52' font-size='12.5' fill='#5b6472'>{subtitle}</text>",
    ]
    for t in y_ticks:
        parts.append(f"<line x1='{left}' x2='{left+pw}' y1='{y(t):.1f}' y2='{y(t):.1f}' stroke='#eef0f4'/>")
        parts.append(f"<text x='{left-10}' y='{y(t)+4:.1f}' font-size='11' text-anchor='end' fill='#8a93a3'>{t:g}</text>")
    parts.append(f"<text transform='translate(18 {top+ph/2}) rotate(-90)' font-size='11.5' text-anchor='middle' fill='#5b6472'>{y_label}</text>")
    for i in range(0, n, max(1, n // 10)):
        parts.append(f"<text x='{x(i):.1f}' y='{top+ph+18}' font-size='11' text-anchor='middle' fill='#8a93a3'>{i+1}</text>")
    parts.append(f"<text x='{left+pw/2}' y='{height-12}' font-size='11.5' text-anchor='middle' fill='#5b6472'>{x_label}</text>")
    lx = left + pw
    for label, colour, values, dashed in reversed(series):
        pts = " ".join(f"{x(i):.1f},{y(v):.1f}" for i, v in enumerate(values))
        dash = " stroke-dasharray='5 4'" if dashed else ""
        parts.append(f"<polyline points='{pts}' fill='none' stroke='{colour}' stroke-width='2.4' stroke-linejoin='round'{dash}/>")
    for label, colour, values, dashed in series:
        w = 14 + 7 * len(label) + 18
        lx -= w
    for label, colour, values, dashed in series:
        dash = " stroke-dasharray='5 4'" if dashed else ""
        parts.append(f"<line x1='{lx}' x2='{lx+14}' y1='{top-22}' y2='{top-22}' stroke='{colour}' stroke-width='2.4'{dash}/>")
        parts.append(f"<text x='{lx+19}' y='{top-18}' font-size='11.5' fill='#374151'>{label}</text>")
        lx += 14 + 7 * len(label) + 18
    parts.append("</svg>")
    (OUT / name).write_text("\n".join(parts), encoding="utf-8")


def bars(name, title, subtitle, rows, width=760):
    """`rows`: (label, before, after, unit, better); better is 'lower' or 'higher'."""
    left, top, row_h = 210, 74, 46
    height = top + row_h * len(rows) + 24
    pw = width - left - 90
    parts = [
        f"<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}' viewBox='0 0 {width} {height}' {FONT}>",
        f"<rect x='0.5' y='0.5' width='{width-1}' height='{height-1}' rx='14' fill='#ffffff' stroke='#e3e6ec'/>",
        f"<text x='24' y='32' font-size='17' font-weight='600' fill='#111827'>{title}</text>",
        f"<text x='24' y='52' font-size='12.5' fill='#5b6472'>{subtitle}</text>",
    ]
    for i, (label, before, after, unit, _) in enumerate(rows):
        y0 = top + i * row_h
        m = max(before, after) or 1
        parts.append(f"<text x='24' y='{y0+20}' font-size='13' fill='#111827'>{label}</text>")
        for j, (v, colour) in enumerate([(before, GREY), (after, BLUE)]):
            w = pw * v / m
            yy = y0 + 6 + j * 17
            parts.append(f"<rect x='{left}' y='{yy}' width='{max(w, 2):.1f}' height='13' rx='4' fill='{colour}'/>")
            parts.append(f"<text x='{left + max(w, 2) + 6:.1f}' y='{yy+11}' font-size='11.5' fill='#374151'>{v:g} {unit}</text>")
    parts.append(f"<rect x='{width-190}' y='22' width='12' height='12' rx='3' fill='{GREY}'/><text x='{width-172}' y='32' font-size='11.5' fill='#374151'>AWDL on</text>")
    parts.append(f"<rect x='{width-100}' y='22' width='12' height='12' rx='3' fill='{BLUE}'/><text x='{width-82}' y='32' font-size='11.5' fill='#374151'>AWDL off</text>")
    parts.append("</svg>")
    (OUT / name).write_text("\n".join(parts), encoding="utf-8")


# Facts about other tools, as their own pages describe them (December 2026); corrections welcome.
COMPARISON_COLS = ["To connect you need", "Your screen travels", "Open source", "Free for personal use", "Can be controlled"]
COMPARISON = [
    ("Deskbridge", ["Tailscale (free)", "Direct, else Tailscale relay", "Yes (MIT)", "Yes", "Windows, macOS"], True),
    ("TeamViewer", ["ID + password", "Direct, else vendor relay", "No", "Yes, non-commercial", "Windows, macOS, Linux"], False),
    ("Parsec", ["Parsec account", "Direct, else relay", "No", "Yes", "Windows, macOS"], False),
    ("Chrome Remote Desktop", ["Google account", "Direct, else Google relay", "No", "Yes", "Windows, macOS, Linux"], False),
    ("Windows Remote Desktop", ["Open ports or a VPN", "Direct", "No", "Host needs Windows Pro", "Windows Pro"], False),
    ("RustDesk", ["ID + password", "Public or self-hosted relay", "Yes (AGPL)", "Yes", "Windows, macOS, Linux"], False),
]


def table(name, title, subtitle, cols, rows, width=980):
    first, top, row_h = 190, 104, 40
    colw = (width - first - 24) / len(cols)
    height = top + row_h * len(rows) + 20
    parts = [
        f"<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}' viewBox='0 0 {width} {height}' {FONT}>",
        f"<rect x='0.5' y='0.5' width='{width-1}' height='{height-1}' rx='14' fill='#ffffff' stroke='#e3e6ec'/>",
        f"<text x='24' y='32' font-size='17' font-weight='600' fill='#111827'>{title}</text>",
        f"<text x='24' y='52' font-size='12.5' fill='#5b6472'>{subtitle}</text>",
    ]
    for j, c in enumerate(cols):
        x = first + j * colw + 8
        parts.append(f"<text x='{x:.0f}' y='{top-16}' font-size='11.5' font-weight='600' fill='#5b6472'>{c}</text>")
    for i, (name_, cells, ours) in enumerate(rows):
        y = top + i * row_h
        if ours:
            parts.append(f"<rect x='12' y='{y-2}' width='{width-24}' height='{row_h-4}' rx='8' fill='#eef3ff' stroke='#c9d8ff'/>")
        elif i % 2 == 0:
            parts.append(f"<rect x='12' y='{y-2}' width='{width-24}' height='{row_h-4}' rx='8' fill='#f7f8fa'/>")
        weight = "700" if ours else "600"
        colour = BLUE if ours else "#111827"
        parts.append(f"<text x='24' y='{y+22}' font-size='13' font-weight='{weight}' fill='{colour}'>{name_}</text>")
        for j, cell in enumerate(cells):
            x = first + j * colw + 8
            good = cell.startswith("Yes")
            fill = "#0f7a3d" if good else "#374151"
            parts.append(f"<text x='{x:.0f}' y='{y+22}' font-size='12' fill='{fill}'>{cell}</text>")
    parts.append("</svg>")
    (OUT / name).write_text("\n".join(parts), encoding="utf-8")


def percentile(sorted_values, p):
    """Nearest-rank percentile, as latency-probe prints it."""
    import math
    k = min(max(math.ceil(p * len(sorted_values)), 1), len(sorted_values))
    return sorted_values[k - 1]


def read_latencies(path):
    with open(path, newline="", encoding="utf-8") as f:
        return sorted(float(row["latency_ms"]) for row in csv.DictReader(f) if row.get("latency_ms"))


def comparison(data_dir=OUT / "data", out_dir=OUT, name="latency-comparison.svg", width=760):
    """One row per CSV in `data_dir` (app = file name): a box from p25 to p75, a tick at the
    median, a whisker from the minimum to p95, and the numbers. Sorted by median. Draws
    nothing (and returns None) when there are no CSVs: no data is made up."""
    files = sorted(Path(data_dir).glob("*.csv"))
    apps = []
    for f in files:
        v = read_latencies(f)
        if v:
            apps.append((f.stem, v))
    if not apps:
        return None
    apps.sort(key=lambda a: percentile(a[1], 0.5))
    left, right, top, row_h = 190, 30, 92, 44
    height = top + row_h * len(apps) + 52
    pw = width - left - right
    x_max = max(percentile(v, 0.95) for _, v in apps)
    step = next(s for s in (1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000) if x_max / s <= 8)
    x_max = step * (int(x_max / step) + 1)
    x = lambda v: left + pw * min(v, x_max) / x_max
    parts = [
        f"<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='{height}' viewBox='0 0 {width} {height}' {FONT}>",
        f"<rect x='0.5' y='0.5' width='{width-1}' height='{height-1}' rx='14' fill='#ffffff' stroke='#e3e6ec'/>",
        f"<text x='24' y='32' font-size='17' font-weight='600' fill='#111827'>Glass-to-glass latency by app</text>",
        f"<text x='24' y='52' font-size='12.5' fill='#5b6472'>Time code on the remote screen, read off the viewer's. Box p25–p75, tick median, line min–p95.</text>",
    ]
    for t in range(0, int(x_max) + 1, step):
        parts.append(f"<line x1='{x(t):.1f}' x2='{x(t):.1f}' y1='{top-10}' y2='{top + row_h*len(apps) - 8}' stroke='#eef0f4'/>")
        parts.append(f"<text x='{x(t):.1f}' y='{top + row_h*len(apps) + 8}' font-size='11' text-anchor='middle' fill='#8a93a3'>{t:g}</text>")
    parts.append(f"<text x='{left + pw/2}' y='{height-14}' font-size='11.5' text-anchor='middle' fill='#5b6472'>milliseconds (lower is better)</text>")
    for i, (app, v) in enumerate(apps):
        y0 = top + i * row_h
        lo, p25, med, p75, p95 = v[0], percentile(v, 0.25), percentile(v, 0.5), percentile(v, 0.75), percentile(v, 0.95)
        colour = BLUE if app.lower() == "deskbridge" else GREY
        parts.append(f"<text x='24' y='{y0+12}' font-size='13' fill='#111827'>{app}</text>")
        parts.append(f"<text x='24' y='{y0+28}' font-size='11' fill='#5b6472'>median {med:.1f} · p95 {p95:.1f} ms · n={len(v)}</text>")
        parts.append(f"<line x1='{x(lo):.1f}' x2='{x(p95):.1f}' y1='{y0+10}' y2='{y0+10}' stroke='{colour}' stroke-width='2'/>")
        parts.append(f"<rect x='{x(p25):.1f}' y='{y0}' width='{max(x(p75)-x(p25), 2):.1f}' height='20' rx='4' fill='{colour}' fill-opacity='0.35' stroke='{colour}'/>")
        parts.append(f"<line x1='{x(med):.1f}' x2='{x(med):.1f}' y1='{y0-3}' y2='{y0+23}' stroke='{colour}' stroke-width='3'/>")
    parts.append("</svg>")
    path = Path(out_dir) / name
    path.write_text("\n".join(parts), encoding="utf-8")
    return path


def main():
    table(
        "comparison.svg",
        "How Deskbridge compares",
        "From each tool's own documentation, December 2026. Latency isn't compared here: see the README for why.",
        COMPARISON_COLS,
        COMPARISON,
    )
    chart(
        "latency-wifi.svg",
        "Latency, Mac on Wi-Fi → PC, while scrolling",
        "Capture on the Mac to on screen on the PC, per second. AWDL (AirDrop's radio) on vs. off.",
        [("Average, AWDL off", BLUE, [r[1] for r in AWDL_OFF], False),
         ("Worst, AWDL off", BLUE, [r[2] for r in AWDL_OFF], True),
         ("Average, AWDL on", AMBER, [r[1] for r in AWDL_ON], False),
         ("Worst, AWDL on", AMBER, [r[2] for r in AWDL_ON], True)],
        140, "milliseconds", "second", [0, 20, 40, 60, 80, 100, 120, 140],
    )
    chart(
        "frames-wifi.svg",
        "Frames shown per second, Mac on Wi-Fi → PC",
        "2560×1440 at 120 Hz, HEVC, 20 s of fast scrolling. Each lost frame costs a keyframe.",
        [("AWDL off", BLUE, [r[0] for r in AWDL_OFF], False), ("AWDL on", AMBER, [r[0] for r in AWDL_ON], False)],
        125, "frames per second", "second", [0, 30, 60, 90, 120],
    )
    chart(
        "pacing.svg",
        "Adaptive pacing on a narrow link",
        "Test stream through a simulated 80 Mbps uplink with a 48 KB queue: frames that arrive whole.",
        [("Adaptive pacing", VIOLET, ADAPTIVE, False), ("Fixed 200 Mbps burst", RED, FIXED, False)],
        125, "frames per second", "second", [0, 30, 60, 90, 120],
    )
    avg = lambda rows, k: round(sum(r[k] for r in rows) / len(rows), 1)
    bars(
        "awdl-summary.svg",
        "What switching AWDL off did",
        "Same Mac, same Wi-Fi, same 20 s scroll test. Deskbridge now does it automatically while streaming.",
        [("Frames shown (avg)", avg(AWDL_ON, 0), avg(AWDL_OFF, 0), "fps", "higher"),
         ("Latency (avg)", 25.8, 8.7, "ms", "lower"),
         ("Worst latency", max(r[2] for r in AWDL_ON), max(r[2] for r in AWDL_OFF), "ms", "lower"),
         ("Frames lost", sum(r[3] for r in AWDL_ON), sum(r[3] for r in AWDL_OFF), "", "lower")],
    )
    if comparison() is None:
        print("no CSVs in docs/charts/data/: skipped latency-comparison.svg")
    print("wrote", ", ".join(p.name for p in sorted(OUT.glob("*.svg"))))


if __name__ == "__main__":
    main()
