"""Draws Deskbridge's icon, and the installers' artwork, in every format the installers need.

    python packaging/icon/make_icon.py

Two screens joined by a bridge arc (the app's one identity motif), white on a flat cobalt
rounded square (#2E6FE6, the app's accent; see docs/DESIGN.md). Drawn at 4x and scaled down
for smooth edges.

Also draws, from the same icon, flat and without gradients:
- the Windows installer's wizard images (packaging/windows/wizard/), one per DPI scale, so
  Inno Setup can pick the sharpest;
- the macOS disk image's window background (packaging/macos/dmg/), at 1x and 2x.
"""
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[2]
S = 1024 * 4  # drawing size

COBALT = (46, 111, 230)  # #2E6FE6, the accent
GRAPHITE = (15, 17, 21)  # #0F1115, the app's page colour
# The disk image window's background: a mid graphite, because Finder draws the icons' labels
# black in light mode and white in dark mode; on #70757F both read at 4.5:1 or better.
DMG_BACKGROUND = (0x70, 0x75, 0x7F)
DMG_ARROW = (0xD5, 0xD8, 0xDE)

# Inno Setup's image areas at 100% to 250% DPI (WizardImageFile / WizardSmallImageFile help).
WIZARD_LARGE = {100: (202, 386), 125: (269, 515), 150: (336, 643), 175: (403, 772), 200: (430, 824), 225: (498, 953), 250: (534, 1022)}
WIZARD_SMALL = {100: 58, 125: 77, 150: 97, 175: 116, 200: 124, 225: 143, 250: 159}
# The disk image window (points) and where its two icons sit (centres; dmg-settings.py).
DMG_WINDOW = (640, 400)
DMG_ICONS = ((170, 185), (470, 185))
DMG_ICON_SIZE = 128


def draw(shadow: bool = True) -> Image.Image:
    # Background: flat cobalt, rounded square (macOS-style proportions: 824 of 1024).
    grad = Image.new("RGBA", (S, S), (*COBALT, 255))
    margin = S * 100 // 1024
    radius = S * 185 // 1024
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle([margin, margin, S - margin, S - margin], radius, fill=255)
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    if shadow:
        # A soft shadow under the square (the app icon, like other macOS icons; not the flat art).
        from PIL import ImageFilter

        under = Image.new("RGBA", (S, S), (0, 0, 0, 0))
        ImageDraw.Draw(under).rounded_rectangle(
            [margin, margin + S * 18 // 1024, S - margin, S - margin + S * 18 // 1024], radius, fill=(10, 10, 40, 110)
        )
        img = Image.alpha_composite(img, under.filter(ImageFilter.GaussianBlur(S * 20 // 1024)))
    img.paste(grad, (0, 0), mask)
    # The drawing goes on its own layer, then over the square.
    layer = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    u = S / 1024
    w = round(46 * u)  # stroke
    white = (255, 255, 255, 255)

    def screen(x0, y0, x1, y1):
        d.rounded_rectangle([x0 * u, y0 * u, x1 * u, y1 * u], round(30 * u), outline=white, width=w)
        cx = (x0 + x1) / 2
        d.line([(cx * u, y1 * u), (cx * u, (y1 + 52) * u)], fill=white, width=w)
        d.rounded_rectangle([(cx - 64) * u, (y1 + 52) * u - w / 2, (cx + 64) * u, (y1 + 52) * u + w / 2], w / 2, fill=white)

    # Two screens side by side, and the bridge between them: an arc from one's top to the other's.
    screen(166, 452, 474, 664)
    screen(550, 452, 858, 664)
    d.arc([326 * u, 262 * u, 698 * u, 642 * u], 180, 360, fill=white, width=w)
    img = Image.alpha_composite(img, layer)
    return img


def square(icon: Image.Image, visible: float) -> Image.Image:
    """The icon scaled so its rounded square (824 of 1024) is `visible` pixels wide."""
    size = round(visible * 1024 / 824)
    return icon.resize((size, size), Image.LANCZOS)


def wizard_large(flat: Image.Image, w: int, h: int) -> Image.Image:
    # A graphite panel with the icon a little above the middle; reads beside both the light and
    # the dark wizard.
    img = Image.new("RGBA", (w, h), (*GRAPHITE, 255))
    icon = square(flat, w * 0.40)
    img.alpha_composite(icon, ((w - icon.width) // 2, round(h * 0.40 - icon.height / 2)))
    return img.convert("RGB")


def wizard_small(flat: Image.Image, size: int) -> Image.Image:
    # The icon alone, on transparency, for the top-right corner of the inner pages.
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    icon = square(flat, size * 0.86)
    img.alpha_composite(icon, ((size - icon.width) // 2, (size - icon.height) // 2))
    return img


def dmg_background(scale: int) -> Image.Image:
    # Flat mid graphite and one arrow from the app to Applications. Drawn at 4x, then scaled.
    k = 4 * scale
    w, h = DMG_WINDOW
    img = Image.new("RGB", (w * k, h * k), DMG_BACKGROUND)
    d = ImageDraw.Draw(img)
    (x0, y), (x1, _) = DMG_ICONS
    gap = DMG_ICON_SIZE / 2 + 34
    a, b = (x0 + gap) * k, (x1 - gap) * k
    yy, t, head = y * k, 3 * k, 11 * k
    d.line([(a, yy), (b - t, yy)], fill=DMG_ARROW, width=t)
    for dy in (-head, head):
        d.line([(b - head, yy + dy), (b, yy)], fill=DMG_ARROW, width=t)
    for px, py in [(a, yy), (b, yy), (b - head, yy - head), (b - head, yy + head)]:
        d.ellipse([px - t / 2, py - t / 2, px + t / 2, py + t / 2], fill=DMG_ARROW)  # round caps
    return img.resize((w * scale, h * scale), Image.LANCZOS)


def main():
    big = draw().resize((1024, 1024), Image.LANCZOS)
    flat = draw(shadow=False).resize((2048, 2048), Image.LANCZOS)
    out = {
        "assets": ROOT / "crates/app/assets",
        "windows": ROOT / "packaging/windows",
        "wizard": ROOT / "packaging/windows/wizard",
        "macos": ROOT / "packaging/macos",
        "dmg": ROOT / "packaging/macos/dmg",
        "linux": ROOT / "packaging/linux",
    }
    for p in out.values():
        p.mkdir(parents=True, exist_ok=True)
    big.resize((256, 256), Image.LANCZOS).save(out["assets"] / "logo.png")
    big.save(out["linux"] / "deskbridge.png")
    for size in (16, 32, 48, 64, 128, 256, 512):
        big.resize((size, size), Image.LANCZOS).save(out["linux"] / f"deskbridge-{size}.png")
    big.save(out["windows"] / "deskbridge.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    big.save(out["macos"] / "Deskbridge.icns")
    for pct, (w, h) in WIZARD_LARGE.items():
        wizard_large(flat, w, h).save(out["wizard"] / f"large-{pct}.png", optimize=True)
    for pct, size in WIZARD_SMALL.items():
        wizard_small(flat, size).save(out["wizard"] / f"small-{pct}.png", optimize=True)
    dmg_background(1).save(out["dmg"] / "background.png", optimize=True)
    dmg_background(2).save(out["dmg"] / "background@2x.png", optimize=True)
    print("wrote", ", ".join(str(p.relative_to(ROOT)) for p in out.values()))


if __name__ == "__main__":
    main()
