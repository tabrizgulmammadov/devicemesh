"""Generate the DeviceMesh brand files in assets/brand/ from one geometry.

Run: python scripts/brand/make-icons.py   (needs Pillow)
The SVG and the raster files use the same nodes and links, so they always match.
"""

import math
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

OUT = Path(__file__).resolve().parents[2] / "assets" / "brand"
TOP, BOTTOM = (13, 148, 136), (30, 58, 138)  # teal-600 -> blue-900
ACCENT = (94, 234, 212)  # teal-300
WHITE = (255, 255, 255)
NAVY = (15, 23, 42)

# 512 x 512 design space: six devices on a hexagon around one controller.
C = 256
R = 150
NODES = [(C + R * math.cos(math.radians(90 + 60 * i)), C - R * math.sin(math.radians(90 + 60 * i))) for i in range(6)]
LINKS = [(NODES[i], NODES[(i + 1) % 6]) for i in range(6)] + [((C, C), n) for n in NODES]
NODE_R, HUB_R, HUB_RING, LINE_W = 30, 46, 14, 14


def svg() -> str:
    links = "".join(f'<line x1="{a[0]:.1f}" y1="{a[1]:.1f}" x2="{b[0]:.1f}" y2="{b[1]:.1f}"/>' for a, b in LINKS)
    nodes = "".join(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{NODE_R}"/>' for x, y in NODES)
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" role="img" aria-label="DeviceMesh">'
        '<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="rgb{TOP}"/><stop offset="1" stop-color="rgb{BOTTOM}"/>'
        '</linearGradient></defs>'
        '<rect width="512" height="512" rx="112" fill="url(#g)"/>'
        f'<g stroke="#fff" stroke-opacity="0.85" stroke-width="{LINE_W}" stroke-linecap="round">{links}</g>'
        f'<g fill="#fff">{nodes}</g>'
        f'<circle cx="{C}" cy="{C}" r="{HUB_R}" fill="rgb{ACCENT}" stroke="#fff" stroke-width="{HUB_RING}"/>'
        "</svg>\n"
    )


def gradient(w: int, h: int) -> Image.Image:
    img = Image.new("RGB", (w, h))
    d = ImageDraw.Draw(img)
    for y in range(h):
        t = y / max(h - 1, 1)
        d.line([(0, y), (w, y)], fill=tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM)))
    return img


def mark(size: int, rounded: bool, scale: float = 1.0) -> Image.Image:
    """The icon at `size` px. `scale` shrinks the mesh (a round crop needs margin)."""
    s = 4  # supersampling for smooth edges
    big = size * s
    k = big / 512
    img = gradient(big, big).convert("RGBA")
    if rounded:
        mask = Image.new("L", (big, big), 0)
        ImageDraw.Draw(mask).rounded_rectangle([0, 0, big - 1, big - 1], radius=112 * k, fill=255)
        img.putalpha(mask)
    layer = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)

    def p(x: float, y: float) -> tuple[float, float]:
        return ((C + (x - C) * scale) * k, (C + (y - C) * scale) * k)

    lw = LINE_W * scale * k
    for a, b in LINKS:
        d.line([p(*a), p(*b)], fill=WHITE + (217,), width=round(lw))
        for x, y in (p(*a), p(*b)):
            d.ellipse([x - lw / 2, y - lw / 2, x + lw / 2, y + lw / 2], fill=WHITE + (217,))
    for x, y in (p(*n) for n in NODES):
        r = NODE_R * scale * k
        d.ellipse([x - r, y - r, x + r, y + r], fill=WHITE + (255,))
    x, y = p(C, C)
    r_out, r_in = (HUB_R + HUB_RING / 2) * scale * k, (HUB_R - HUB_RING / 2) * scale * k
    d.ellipse([x - r_out, y - r_out, x + r_out, y + r_out], fill=WHITE + (255,))
    d.ellipse([x - r_in, y - r_in, x + r_in, y + r_in], fill=ACCENT + (255,))
    img = Image.alpha_composite(img, layer)
    if rounded:
        img.putalpha(Image.composite(img.getchannel("A"), Image.new("L", (big, big), 0), mask))
    return img.resize((size, size), Image.LANCZOS)


def font(px: int, bold: bool) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    names = ["segoeuib.ttf", "DejaVuSans-Bold.ttf", "Arial Bold.ttf"] if bold else ["segoeui.ttf", "DejaVuSans.ttf", "Arial.ttf"]
    for n in names:
        try:
            return ImageFont.truetype(n, px)
        except OSError:
            continue
    return ImageFont.load_default(px)


def social() -> Image.Image:
    """GitHub social preview, 1280 x 640."""
    img = Image.new("RGB", (1280, 640), NAVY)
    icon = mark(300, rounded=True)
    img.paste(icon, (120, 170), icon)
    d = ImageDraw.Draw(img)
    d.text((480, 205), "DeviceMesh", font=font(112, True), fill=WHITE)
    d.text((484, 345), "Connect. Control. Anywhere.", font=font(48, False), fill=ACCENT)
    d.text((484, 420), "Your Windows, Linux and macOS devices, from Telegram.", font=font(30, False), fill=(203, 213, 225))
    return img


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "devicemesh.svg").write_text(svg(), encoding="utf-8", newline="\n")
    for n in (512, 256, 128):
        mark(n, rounded=True).save(OUT / f"devicemesh-{n}.png", optimize=True)
    # Telegram crops the bot photo to a circle and accepts only JPG (Bot API setMyProfilePhoto).
    mark(640, rounded=False, scale=0.82).convert("RGB").save(OUT / "bot-avatar.jpg", quality=92, optimize=True)
    mark(256, rounded=True).save(OUT / "devicemesh.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    # macOS .icns needs iconutil (macOS only); the .pkg installer does not show an app icon.
    social().save(OUT / "social-preview.png", optimize=True)
    print("written:", ", ".join(sorted(p.name for p in OUT.iterdir())))


if __name__ == "__main__":
    main()
