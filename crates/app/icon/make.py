"""Draws the app's icon: a warm rounded square with a white play sign.

  python crates/app/icon/make.py

Writes icon.png (512, the window's icon) and kinopub.ico (16…256, the
exe's) beside this file. Needs Pillow.
"""
import math
import os
from PIL import Image, ImageDraw, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
S = 1024  # drawn large, scaled down


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def rounded_triangle(cx, cy, r, radius, steps=24):
    """A play sign pointing right, its corners rounded by `radius`."""
    corners = [(cx + r * math.cos(a), cy + r * math.sin(a)) for a in (0, 2 * math.pi / 3, 4 * math.pi / 3)]
    pts = []
    for i, (x, y) in enumerate(corners):
        px, py = corners[i - 1]
        nx, ny = corners[(i + 1) % 3]
        # Unit vectors to the neighbours; the arc sits where a circle of
        # `radius` touches both sides.
        def unit(dx, dy):
            d = math.hypot(dx, dy)
            return dx / d, dy / d
        u1, u2 = unit(px - x, py - y), unit(nx - x, ny - y)
        half = math.acos(u1[0] * u2[0] + u1[1] * u2[1]) / 2
        back = radius / math.tan(half)
        bis = unit(u1[0] + u2[0], u1[1] + u2[1])
        dist = radius / math.sin(half)
        ox, oy = x + bis[0] * dist, y + bis[1] * dist
        a1 = math.atan2(y + u1[1] * back - oy, x + u1[0] * back - ox)
        a2 = math.atan2(y + u2[1] * back - oy, x + u2[0] * back - ox)
        while a2 < a1:
            a2 += 2 * math.pi
        if a2 - a1 > math.pi:
            a1, a2 = a2, a1 + 2 * math.pi
        for k in range(steps + 1):
            a = a1 + (a2 - a1) * k / steps
            pts.append((ox + radius * math.cos(a), oy + radius * math.sin(a)))
    return pts


def draw(size_hint):
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    # Small sizes fill more of the square (a margin of one pixel reads as
    # nothing at 16 px).
    pad = S * (0.03 if size_hint <= 32 else 0.06)
    box = (pad, pad, S - pad, S - pad)
    rad = (S - 2 * pad) * 0.235

    # The square: a diagonal gradient, orange at the top left to raspberry.
    grad = Image.new("RGBA", (S, S))
    top, bottom = (255, 122, 61), (214, 36, 110)
    px = grad.load()
    for y in range(S):
        for x in range(S):
            px[x, y] = lerp(top, bottom, (x * 0.45 + y * 0.55) / S) + (255,)
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle(box, rad, fill=255)
    img.paste(grad, (0, 0), mask)

    # A soft light along the top edge.
    shine = Image.new("L", (S, S), 0)
    sd = ImageDraw.Draw(shine)
    for y in range(int(S * 0.5)):
        sd.line([(0, y), (S, y)], fill=round(34 * (1 - y / (S * 0.5)) ** 2))
    white = Image.new("RGBA", (S, S), (255, 255, 255, 255))
    img.paste(white, (0, 0), Image.composite(shine, Image.new("L", (S, S), 0), mask))

    # The play sign, nudged right to sit visually in the middle, over a
    # faint shadow.
    tri = rounded_triangle(S * 0.54, S * 0.5, S * 0.3, S * 0.065)
    shadow = Image.new("L", (S, S), 0)
    ImageDraw.Draw(shadow).polygon([(x, y + S * 0.018) for x, y in tri], fill=90)
    shadow = shadow.filter(ImageFilter.GaussianBlur(S * 0.022))
    img.paste(Image.new("RGBA", (S, S), (90, 10, 40, 255)), (0, 0), Image.composite(shadow, Image.new("L", (S, S), 0), mask))
    ImageDraw.Draw(img).polygon(tri, fill=(255, 255, 255, 255))
    return img


def main():
    big = draw(256)
    big.resize((512, 512), Image.LANCZOS).save(os.path.join(HERE, "icon.png"))
    small = draw(16)
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    frames = [(small if n <= 32 else big).resize((n, n), Image.LANCZOS) for n in sizes]
    frames[-1].save(os.path.join(HERE, "kinopub.ico"), sizes=[(n, n) for n in sizes], append_images=frames[:-1])
    print("icon.png, kinopub.ico")


if __name__ == "__main__":
    main()
