#!/usr/bin/env python3
"""Build the application icon assets from the master PNG.

Input:
  assets/dualsense_icon_master.png   original 1254x1254 artwork (repo-only master)

Outputs:
  assets/dualsense_icon.png    512x512 palette-optimized source preview
  installer/assets/dsm.ico     multi-size Windows icon (16..256 px)

The ICO uses uncompressed 32bpp BMP frames for <= 64 px (crisp in Explorer,
taskbar and title bars) and 256-color PNG frames for 128/256 px to keep the
binary small (about 70 KB instead of 180 KB+ with truecolor PNG frames).
The same ICO is embedded into the executable resource, the MSI/ARP/shortcuts
and served as /favicon.ico.

Requires Pillow (`pip install pillow`). Dev-time tool only; release builds use
the committed generated files.
"""
import argparse
import io
import os
import struct

from PIL import Image, ImageFilter

SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
PNG_SIZES = {128, 256}


def bmp_frame(img: Image.Image) -> bytes:
    w, h = img.size
    px = img.load()
    xor = bytearray()
    for y in range(h - 1, -1, -1):
        for x in range(w):
            r, g, b, a = px[x, y]
            xor += bytes((b, g, r, a))
    row_bytes = ((w + 31) // 32) * 4
    and_mask = bytearray()
    for y in range(h - 1, -1, -1):
        row = bytearray(row_bytes)
        for x in range(w):
            if px[x, y][3] < 128:
                row[x // 8] |= 0x80 >> (x % 8)
        and_mask += row
    hdr = struct.pack(
        "<IIIHHIIIIII",
        40,
        w,
        h * 2,
        1,
        32,
        0,
        len(xor) + len(and_mask),
        0,
        0,
        0,
        0,
    )
    return hdr + bytes(xor) + bytes(and_mask)


def png_frame(img: Image.Image) -> bytes:
    buf = io.BytesIO()
    q = img.quantize(
        colors=256,
        method=Image.Quantize.FASTOCTREE,
        dither=Image.Dither.FLOYDSTEINBERG,
    )
    q.save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def make_frame(master: Image.Image, size: int) -> bytes:
    small = master.resize((size, size), Image.Resampling.LANCZOS)
    if size <= 48:
        small = small.filter(ImageFilter.UnsharpMask(radius=0.6, percent=70, threshold=1))
    return png_frame(small) if size in PNG_SIZES else bmp_frame(small)


def write_ico(frames, path: str) -> None:
    n = len(frames)
    header = bytearray(struct.pack("<HHH", 0, 1, n))
    offset = 6 + 16 * n
    entries = bytearray()
    for size, blob in frames:
        w = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", w, w, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
    with open(path, "wb") as f:
        f.write(header + entries + b"".join(blob for _, blob in frames))


def main() -> None:
    here = os.path.dirname(os.path.abspath(__file__))
    root = os.path.dirname(here)
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--source", default=os.path.join(root, "assets", "dualsense_icon_master.png"))
    ap.add_argument("--preview-size", type=int, default=512)
    args = ap.parse_args()

    master = Image.open(args.source).convert("RGBA")
    if master.width != master.height:
        side = min(master.width, master.height)
        left = (master.width - side) // 2
        top = (master.height - side) // 2
        master = master.crop((left, top, left + side, top + side))

    out_png = os.path.join(root, "assets", "dualsense_icon.png")
    out_ico = os.path.join(root, "installer", "assets", "dsm.ico")
    os.makedirs(os.path.dirname(out_png), exist_ok=True)
    os.makedirs(os.path.dirname(out_ico), exist_ok=True)

    preview = master.resize((args.preview_size, args.preview_size), Image.Resampling.LANCZOS)
    q = preview.quantize(
        colors=256,
        method=Image.Quantize.FASTOCTREE,
        dither=Image.Dither.FLOYDSTEINBERG,
    )
    q.save(out_png, format="PNG", optimize=True)

    frames = [(s, make_frame(master, s)) for s in SIZES]
    write_ico(frames, out_ico)
    print(f"wrote {out_png} ({os.path.getsize(out_png)} bytes, {args.preview_size}x{args.preview_size})")
    print(f"wrote {out_ico} ({os.path.getsize(out_ico)} bytes, sizes {SIZES})")


if __name__ == "__main__":
    main()
