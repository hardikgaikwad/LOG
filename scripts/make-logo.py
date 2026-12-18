"""Draws the L:OG logo from the app's own 5x7 pixel letters (src/pixel.rs).

Writes assets/logo.png and assets/log.ico. Needs Pillow: pip install pillow
"""
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

RED = (227, 23, 10)
GHOST = (206, 18, 7)  # unlit pixels, as on the timer
WHITE = (255, 255, 255)

BIG = ["10000 0 01110 01110", "10000 0 10001 10001", "10000 1 10001 10000", "10000 0 10001 10111",
       "10000 1 10001 10001", "10000 0 10001 10001", "11111 0 01110 01110"]
# At the smallest icon sizes 5x7 letters don't fit.
SMALL = ["100 0 111 111", "100 1 101 100", "100 0 101 101", "100 1 101 101", "111 0 111 111"]


def render(size: int) -> Image.Image:
    rows = SMALL if size <= 32 else BIG
    cols = len(rows[0])
    cell = max(1, round(size * 0.72 / cols))
    while cell * cols > size - 2:
        cell -= 1
    gap = max(1, cell // 8) if cell >= 4 else 0
    x0, y0 = (size - cols * cell + gap) // 2, (size - len(rows) * cell + gap) // 2

    # Rounded square, smoothed by drawing it four times larger.
    mask = Image.new("L", (size * 4, size * 4), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size * 4 - 1, size * 4 - 1), radius=size * 0.8, fill=255)
    mask = mask.resize((size, size), Image.LANCZOS)

    tile = Image.new("RGB", (size, size), RED)
    lit = Image.new("L", (size, size), 0)
    draw, light = ImageDraw.Draw(tile), ImageDraw.Draw(lit)
    for r, row in enumerate(rows):
        for c, bit in enumerate(row):
            box = (x0 + c * cell, y0 + r * cell, x0 + (c + 1) * cell - gap - 1, y0 + (r + 1) * cell - gap - 1)
            if bit == "1":
                light.rectangle(box, fill=255)
            elif bit == "0" and cell >= 4:
                draw.rectangle(box, fill=GHOST)
    if size >= 128:  # the soft light of a lit display
        halo = lit.filter(ImageFilter.GaussianBlur(cell * 0.9)).point(lambda v: int(v * 0.45))
        tile.paste(WHITE, mask=halo)
    tile.paste(WHITE, mask=lit)
    tile.putalpha(mask)
    return tile


def main() -> None:
    out = Path(__file__).resolve().parent.parent / "assets"
    out.mkdir(exist_ok=True)
    render(512).save(out / "logo.png", optimize=True)
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    images = [render(s) for s in sizes]
    images[-1].save(out / "log.ico", sizes=[(s, s) for s in sizes], append_images=images[:-1])


if __name__ == "__main__":
    main()
