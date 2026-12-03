"""Draws Deskbridge's icon and writes it in every format the installers need.

    python packaging/icon/make_icon.py

Two screens joined by a bridge arc (the app's one identity motif), white on a flat cobalt
rounded square (#2E6FE6, the app's accent; see docs/DESIGN.md). Drawn at 4x and scaled down
for smooth edges.
"""
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parents[2]
S = 1024 * 4  # drawing size


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def draw() -> Image.Image:
    # Background: diagonal gradient, rounded square (macOS-style proportions: 824 of 1024).
    grad = Image.new("RGBA", (S, S))
    top = bottom = (46, 111, 230)  # flat cobalt: no gradient
    gp = grad.load()
    for y in range(S):
        for x in range(0, S, 4):
            c = lerp(top, bottom, (0.35 * x + y) / (1.35 * S))
            for dx in range(4):
                gp[x + dx, y] = (*c, 255)
    margin = S * 100 // 1024
    radius = S * 185 // 1024
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle([margin, margin, S - margin, S - margin], radius, fill=255)
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    # A soft shadow under the square.
    shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(
        [margin, margin + S * 18 // 1024, S - margin, S - margin + S * 18 // 1024], radius, fill=(10, 10, 40, 110)
    )
    img = Image.alpha_composite(img, shadow.filter(ImageFilter.GaussianBlur(S * 20 // 1024)))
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


def main():
    big = draw().resize((1024, 1024), Image.LANCZOS)
    out = {
        "assets": ROOT / "crates/app/assets",
        "windows": ROOT / "packaging/windows",
        "macos": ROOT / "packaging/macos",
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
    print("wrote", ", ".join(str(p.relative_to(ROOT)) for p in out.values()))


if __name__ == "__main__":
    main()
