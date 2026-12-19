#!/usr/bin/env python3
"""
img2dots.py — Convert any image into a 24-bit ANSI dot-matrix (`▪` or `●`)
for Lisc (`assets/lain.txt`) or direct terminal display with automatic window fitting.

Uses ImageMagick (`magick`) if installed (zero pip dependencies required), or Pillow.

Examples:
  # Generate 144x120 phosphor-green CRT dot-matrix master asset for Lisc:
  python3 scripts/img2dots.py lain.png -W 144 -H 120 --green -o assets/lain.txt

  # Preview directly in current terminal, auto-fitting terminal window size:
  python3 scripts/img2dots.py lain.png --auto --green

  # Use full original RGB colors and round dots `●`:
  python3 scripts/img2dots.py lain.png --auto --color --char ●
"""

import argparse
import os
import shutil
import subprocess
import sys


def load_rgb_pixels(
    image_path: str, max_width: int, max_height: int
) -> tuple[int, int, list[tuple[int, int, int]]]:
    """Proportionally scale image to fit within (max_width, max_height) without distortion."""
    iw, ih = get_image_size(image_path)
    scale = min(max_width / iw, max_height / ih)
    width = max(1, int(round(iw * scale)))
    height = max(1, int(round(ih * scale)))

    if shutil.which("magick") or shutil.which("convert"):
        bin_name = "magick" if shutil.which("magick") else "convert"
        cmd = [
            bin_name,
            image_path,
            "-resize",
            f"{width}x{height}",
            "-depth",
            "8",
            "RGB:-",
        ]
        raw = subprocess.check_output(cmd)
        expected = width * height * 3
        if len(raw) < expected:
            raise RuntimeError(f"Unexpected RGB buffer size: {len(raw)} < {expected}")
        pixels = [(raw[i], raw[i + 1], raw[i + 2]) for i in range(0, expected, 3)]
        return width, height, pixels

    try:
        from PIL import Image
    except ImportError as exc:
        raise RuntimeError("Need either ImageMagick (`magick`) or Python Pillow (`PIL`)") from exc

    img = Image.open(image_path).convert("RGB").resize((width, height), Image.Resampling.LANCZOS)
    return width, height, list(img.getdata())


def get_image_size(image_path: str) -> tuple[int, int]:
    if shutil.which("magick"):
        out = subprocess.check_output(["magick", "identify", "-format", "%w %h", image_path]).decode()
        w, h = out.strip().split()[:2]
        return int(w), int(h)
    from PIL import Image
    with Image.open(image_path) as im:
        return im.size


def to_phosphor_green(r: int, g: int, b: int, black_floor: float = 0.04) -> tuple[int, int, int]:
    """Map pixel luminance to retro CRT phosphor green (#000000 -> #10422C -> #4FD18B -> #9FF5C8)."""
    lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255.0
    if lum <= black_floor:
        return (0, 0, 0)
    # Normalize & slight gamma curve so midtones and facial detail pop cleanly on black
    t = max(0.0, min(1.0, (lum - black_floor) / (1.0 - black_floor)))
    t = t ** 1.08
    if t < 0.78:
        u = t / 0.78
        pr = int(round(79 * (u ** 1.25)))
        pg = int(round(209 * u))
        pb = int(round(139 * (u ** 1.1)))
    else:
        u = (t - 0.78) / 0.22
        pr = int(round(79 + (165 - 79) * u))
        pg = int(round(209 + (248 - 209) * u))
        pb = int(round(139 + (204 - 139) * u))
    return (max(0, min(255, pr)), max(0, min(255, pg)), max(0, min(255, pb)))


def fit_to_terminal(image_path: str, cell_aspect: float = 2.0) -> tuple[int, int]:
    """Compute (cols, rows) preserving original aspect ratio inside current terminal size."""
    ts = shutil.get_terminal_size((80, 24))
    max_w = max(16, ts.columns - 2)
    max_h = max(8, ts.lines - 2)
    iw, ih = get_image_size(image_path)
    # Visual ratio: (cols / (rows * cell_aspect)) == (iw / ih)
    target_w = max_w
    target_h = int(round(target_w * (ih / iw) / cell_aspect))
    if target_h > max_h:
        target_h = max_h
        target_w = int(round(target_h * (iw / ih) * cell_aspect))
    return max(1, target_w), max(1, target_h)


def render_ansi_dots(
    pixels: list[tuple[int, int, int]],
    width: int,
    height: int,
    glyph: str = "▪",
    phosphor_green: bool = True,
) -> str:
    lines: list[str] = []
    for y in range(height):
        row_parts: list[str] = []
        last_rgb = None
        off = y * width
        for x in range(width):
            r, g, b = pixels[off + x]
            if phosphor_green:
                r, g, b = to_phosphor_green(r, g, b)
            if r < 6 and g < 6 and b < 6:
                if last_rgb is not None:
                    row_parts.append("\x1b[0m")
                    last_rgb = None
                row_parts.append(" ")
            else:
                rgb = (r, g, b)
                if rgb != last_rgb:
                    row_parts.append(f"\x1b[38;2;{r};{g};{b}m")
                    last_rgb = rgb
                row_parts.append(glyph)
        if last_rgb is not None:
            row_parts.append("\x1b[0m")
        lines.append("".join(row_parts))
    return "\n".join(lines) + "\n"


def main() -> None:
    p = argparse.ArgumentParser(description="Convert image to 24-bit ANSI dot-matrix (`▪` or `●`).")
    p.add_argument("image", help="Input image path (PNG/JPG/WebP)")
    p.add_argument("-W", "--width", type=int, default=144, help="Output columns (default: 144)")
    p.add_argument("-H", "--height", type=int, default=120, help="Output rows (default: 120)")
    p.add_argument("--auto", action="store_true", help="Auto-fit to current terminal window size")
    p.add_argument("--char", default="▪", help="Dot glyph, e.g. ▪ or ● (default: ▪)")
    p.add_argument("--color", action="store_true", help="Keep original RGB colors instead of phosphor green")
    p.add_argument("-o", "--output", help="Write ANSI output to file (default: stdout)")
    args = p.parse_args()

    if args.auto:
        w, h = fit_to_terminal(args.image)
    else:
        w, h = args.width, args.height

    w, h, pixels = load_rgb_pixels(args.image, w, h)
    ansi = render_ansi_dots(pixels, w, h, glyph=args.char, phosphor_green=not args.color)

    if args.output:
        os.makedirs(os.path.dirname(os.path.abspath(args.output)), exist_ok=True)
        with open(args.output, "w", encoding="utf-8") as f:
            f.write(ansi)
        print(f"Wrote {args.output} ({w}x{h}, {len(ansi)} bytes, glyph={args.char})", file=sys.stderr)
    else:
        sys.stdout.write(ansi)


if __name__ == "__main__":
    main()
