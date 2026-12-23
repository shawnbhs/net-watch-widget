"""Draws the Net Watch app icon (radar / Wi-Fi arcs, navy + cyan) for all OSes.

Run: python packaging/gen_icon.py  (needs Pillow). Writes:
  assets/app-icon.png (1024, macOS), packaging/windows/net-watch.ico,
  packaging/linux/icons/net-watch-{64,128,256}.png
"""
from pathlib import Path
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
S = 1024
NAVY, CYAN, CYAN_2 = (11, 27, 51), (54, 214, 231), (150, 240, 250)


def draw(size: int = S) -> Image.Image:
    k = 4  # supersample, then downscale for smooth edges
    n = size * k
    im = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    pad = int(n * 0.06)
    d.rounded_rectangle([pad, pad, n - pad, n - pad], radius=int(n * 0.22), fill=NAVY)
    import math
    cx, cy = n // 2, int(n * 0.68)  # optical centre of the arcs + dot group
    w = int(n * 0.06)
    for r, col in ((0.42, CYAN), (0.30, CYAN), (0.18, CYAN_2)):
        rr = int(n * r)
        d.arc([cx - rr, cy - rr, cx + rr, cy + rr], 225, 315, fill=col, width=w)
        for a in (225, 315):  # round caps
            mr = rr - w / 2
            x, y = cx + mr * math.cos(math.radians(a)), cy + mr * math.sin(math.radians(a))
            d.ellipse([x - w / 2, y - w / 2, x + w / 2, y + w / 2], fill=col)
    dot = int(n * 0.065)
    d.ellipse([cx - dot, cy - dot, cx + dot, cy + dot], fill=CYAN_2)
    return im.resize((size, size), Image.LANCZOS)


def main() -> None:
    big = draw(S)
    (ROOT / "assets").mkdir(exist_ok=True)
    big.save(ROOT / "assets" / "app-icon.png")
    big.save(ROOT / "packaging" / "windows" / "net-watch.ico",
             sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    icons = ROOT / "packaging" / "linux" / "icons"
    for s in (64, 128, 256):
        draw(s).save(icons / f"net-watch-{s}.png")


if __name__ == "__main__":
    main()
