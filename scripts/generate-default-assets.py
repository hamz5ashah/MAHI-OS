#!/usr/bin/env python3
"""
Procedural fallback PNG generator for ماہی brand assets.
Only writes assets/mahi-logo.png or assets/mahi-wallpaper.png if they do not exist.
Palette: Abyssal Teal (#030e14) & Luminous Ice-Cyan (#5be2ff).
"""
import argparse
import math
import os
import struct
import zlib


def write_png_rgba(path: str, width: int, height: int, rgba_rows: list[bytes]) -> None:
    """Minimal zero-dependency PNG writer fallback if Pillow is unavailable."""
    raw = b"".join(b"\x00" + row for row in rgba_rows)
    compressed = zlib.compress(raw, level=6)

    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", compressed) + chunk(b"IEND", b"")
    with open(path, "wb") as f:
        f.write(png)


def generate_logo(path: str, size: int = 256) -> None:
    try:
        from PIL import Image, ImageDraw, ImageFilter

        img = Image.new("RGBA", (size, size), (3, 14, 20, 0))
        glow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        gd = ImageDraw.Draw(glow)
        cx, cy = size // 2, size // 2

        # Outer luminous cyan orbital ring
        gd.ellipse((24, 24, size - 24, size - 24), outline=(91, 226, 255, 220), width=10)
        gd.ellipse((56, 56, size - 56, size - 56), outline=(41, 175, 214, 160), width=4)
        glow = glow.filter(ImageFilter.GaussianBlur(radius=6))

        base = Image.new("RGBA", (size, size), (3, 14, 20, 255))
        bd = ImageDraw.Draw(base)
        bd.ellipse((12, 12, size - 12, size - 12), fill=(3, 14, 20, 255), outline=(91, 226, 255, 230), width=5)

        # Stylized geometric diamond / crescent glyph in luminous ice-cyan
        pts = [
            (cx, 54),
            (cx + 58, cy),
            (cx, size - 54),
            (cx - 58, cy),
        ]
        bd.polygon(pts, outline=(91, 226, 255, 255), fill=(8, 42, 58, 220))
        bd.ellipse((cx - 18, cy - 18, cx + 18, cy + 18), fill=(91, 226, 255, 255))

        out = Image.alpha_composite(base, glow)
        out.save(path, "PNG")
        return
    except ImportError:
        pass

    # Pure-Python fallback
    rows: list[bytes] = []
    cx, cy = size / 2.0, size / 2.0
    for y in range(size):
        row = bytearray()
        for x in range(size):
            d = math.hypot(x - cx, y - cy)
            ring = math.exp(-((d - size * 0.36) / 6.5) ** 2)
            core = math.exp(-((d) / (size * 0.14)) ** 2)
            glow = min(1.0, ring + core * 0.9)
            r = int(3 + 88 * glow)
            g = int(14 + 212 * glow)
            b = int(20 + 235 * glow)
            a = 255 if d <= size * 0.48 else 0
            row.extend((r, g, b, a))
        rows.append(bytes(row))
    write_png_rgba(path, size, size, rows)


def generate_wallpaper(path: str, width: int = 1920, height: int = 1080) -> None:
    try:
        from PIL import Image, ImageDraw, ImageFilter

        img = Image.new("RGB", (width, height), (3, 14, 20))
        overlay = Image.new("RGBA", (width, height), (0, 0, 0, 0))
        draw = ImageDraw.Draw(overlay)

        cx, cy = width // 2, height // 2
        # Soft abyssal cyan atmospheric radial halos
        for radius, alpha in [(520, 24), (360, 42), (220, 68), (110, 95)]:
            draw.ellipse(
                (cx - radius, cy - radius, cx + radius, cy + radius),
                fill=(91, 226, 255, alpha),
            )
        overlay = overlay.filter(ImageFilter.GaussianBlur(radius=70))

        # Subtle horizon grid / orbital rings
        rings = Image.new("RGBA", (width, height), (0, 0, 0, 0))
        rd = ImageDraw.Draw(rings)
        rd.ellipse((cx - 260, cy - 260, cx + 260, cy + 260), outline=(91, 226, 255, 95), width=3)
        rd.ellipse((cx - 390, cy - 390, cx + 390, cy + 390), outline=(91, 226, 255, 45), width=2)
        for y in range(0, height, 60):
            rd.line([(0, y), (width, y)], fill=(91, 226, 255, 10), width=1)

        final = Image.alpha_composite(img.convert("RGBA"), overlay)
        final = Image.alpha_composite(final, rings).convert("RGB")
        final.save(path, "PNG")
        return
    except ImportError:
        pass

    # Pure-Python fast 1280x720 fallback
    w, h = 1280, 720
    cx, cy = w / 2.0, h / 2.0
    rows: list[bytes] = []
    for y in range(h):
        row = bytearray()
        dy2 = (y - cy) ** 2
        for x in range(w):
            d = math.sqrt((x - cx) ** 2 + dy2)
            aura = math.exp(-(d / 320.0) ** 2) * 0.45
            ring = math.exp(-((d - 180.0) / 8.0) ** 2) * 0.65
            k = min(1.0, aura + ring)
            row.extend((int(3 + 88 * k), int(14 + 212 * k), int(20 + 235 * k), 255))
        rows.append(bytes(row))
    write_png_rgba(path, w, h, rows)


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate fallback PNG assets for ماہی OS.")
    parser.add_argument("--assets-dir", default="assets", help="Target assets directory")
    parser.add_argument("--force", action="store_true", help="Overwrite existing PNG files")
    args = parser.parse_args()

    os.makedirs(args.assets_dir, exist_ok=True)
    logo_path = os.path.join(args.assets_dir, "mahi-logo.png")
    wall_path = os.path.join(args.assets_dir, "mahi-wallpaper.png")

    if args.force or not os.path.exists(logo_path):
        generate_logo(logo_path)
        print(f"[Assets] Generated fallback logo: {logo_path}")
    if args.force or not os.path.exists(wall_path):
        generate_wallpaper(wall_path)
        print(f"[Assets] Generated fallback wallpaper: {wall_path}")


if __name__ == "__main__":
    main()
