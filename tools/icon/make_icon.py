"""Palmline's window icon: "VI" in neon, the VIctory Launcher's colours (deep purple ground, purple border,
pink-to-orange letters with a pink glow). Writes a multi-size .ico and a 256 px preview .png.
Usage: make_icon.py <out.ico> <preview.png>"""
import sys

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

GROUND = (10, 5, 24)        # #0a0518
GROUND_2 = (30, 19, 56)     # #1e1338
BORDER = (74, 47, 122)      # #4a2f7a
PINK = (255, 61, 154)       # #ff3d9a
PINK_2 = (255, 138, 192)    # #ff8ac0
ORANGE = (255, 138, 61)     # #ff8a3d
YELLOW = (255, 209, 102)    # #ffd166
FONT = 'C:/Windows/Fonts/seguibl.ttf'  # Segoe UI Black
S = 1024                     # drawn large, scaled down


def gradient(size, top, bottom):
    g = Image.new('RGB', (1, size))
    for y in range(size):
        t = y / (size - 1)
        g.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)))
    return g.resize((size, size))


def icon():
    img = Image.new('RGBA', (S, S), (0, 0, 0, 0))
    # Rounded square ground with a soft vertical gradient and a purple border.
    mask = Image.new('L', (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle([24, 24, S - 24, S - 24], radius=200, fill=255)
    ground = gradient(S, GROUND_2, GROUND).convert('RGBA')
    img.paste(ground, (0, 0), mask)
    ImageDraw.Draw(img).rounded_rectangle([24, 24, S - 24, S - 24], radius=200, outline=BORDER + (255,), width=28)
    # The letters' shape.
    font = ImageFont.truetype(FONT, 600)
    text = Image.new('L', (S, S), 0)
    d = ImageDraw.Draw(text)
    box = d.textbbox((0, 0), 'VI', font=font)
    w, h = box[2] - box[0], box[3] - box[1]
    d.text(((S - w) / 2 - box[0], (S - h) / 2 - box[1] + 10), 'VI', font=font, fill=255)
    # Glow: the shape blurred wide, in pink, under everything else.
    for radius, strength in ((70, 0.9), (30, 1.0)):
        glow = text.filter(ImageFilter.GaussianBlur(radius)).point(lambda v: min(255, int(v * strength * 1.6)))
        layer = Image.new('RGBA', (S, S), PINK + (0,))
        layer.putalpha(ImageChops.multiply(glow, mask))
        img = Image.alpha_composite(img, layer)
    # Letters: pink at the top to orange at the bottom, a light core line for the neon tube.
    fill = gradient(S, PINK, ORANGE).convert('RGBA')
    fill.putalpha(text)
    img = Image.alpha_composite(img, fill)
    core = text.filter(ImageFilter.MinFilter(31)).filter(ImageFilter.GaussianBlur(6))
    shine = Image.new('RGBA', (S, S), (255, 236, 246, 0))
    shine.putalpha(core.point(lambda v: v * 28 // 100))
    img = Image.alpha_composite(img, shine)
    return img


big = icon()
sizes = [(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (128, 128), (256, 256)]
big.resize((256, 256), Image.LANCZOS).save(sys.argv[1], sizes=sizes)
big.resize((256, 256), Image.LANCZOS).save(sys.argv[2])
strip = Image.new('RGBA', (16 + 32 + 48 + 256 + 40, 256), (20, 20, 20, 255))
x = 0
for n in (16, 32, 48, 256):
    strip.alpha_composite(big.resize((n, n), Image.LANCZOS), (x, 0))
    x += n + 10
strip.save(sys.argv[2].replace('.png', '-sizes.png'))
print('ok')
