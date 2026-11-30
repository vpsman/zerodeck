"""Generate the built-in ASCII fonts with Pillow 13.0.0 and FreeType 2.14.3.

Run python3 rasterize.py /path/to/ttfs. Use Rajdhani-Bold.ttf and
Barlow-Medium.ttf from google/fonts under ofl/rajdhani and ofl/barlow.
The digests below identify the exact inputs. Both fonts are licensed in LICENSE.txt.
"""
import hashlib
import struct
import zlib
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

for source, px, baseline, name, digest in (
    ("Rajdhani-Bold", 19, 14, "display", "691470dd3286a14e9677940d0bf75796179841ba5215cbda1a2c8910a3226afd"),
    ("Barlow-Medium", 15, 11, "body", "f8906f762cb73dca441da034bc363b2d8e2e68bc10d5c05e58717646c20cc4b4"),
):
    path = Path(sys.argv[1]) / (source + ".ttf")
    if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
        raise ValueError(f"Unexpected font file: {path}")
    font = ImageFont.truetype(path, px, layout_engine=ImageFont.Layout.BASIC)
    chars = [chr(i) for i in range(32, 127)]
    boxes = [font.getbbox(ch, anchor="ls") for ch in chars]
    left, top = (min(box[i] for box in boxes) for i in (0, 1))
    width, height = max(b[2] for b in boxes) - left, max(b[3] for b in boxes) - top
    atlas = bytearray([width, height, left % 256, (baseline + top) % 256])
    for ch in chars:
        cell = Image.new("L", (width, height))
        ImageDraw.Draw(cell).text((-left, -top), ch, font=font, fill=255, anchor="ls")
        atlas.append(int(font.getlength(ch)))  # BASIC supplies hinted pixel advances.
        atlas.extend(cell.tobytes())
    Path(__file__).with_name(name + ".bin").write_bytes(atlas)

    # HDMI masks are cropped per glyph. Each index entry stores the offset,
    # dimensions, origin and advance in sixths of a layout pixel.
    font = ImageFont.truetype(path, px * 6, layout_engine=ImageFont.Layout.BASIC)
    chars = "-0123456789:" if name == "display" else chars
    index, masks = bytearray(), bytearray()
    for ch in chars:
        mask, (x, y) = font.getmask2(ch, mode="L", anchor="ls")
        w, h = mask.size
        index.extend(struct.pack("<IBBbbB", len(masks), w, h, x, baseline * 6 + y,
                                 int(font.getlength(ch))))
        masks.extend(bytes(mask))
    Path(__file__).with_name(name + "-hdmi.bin").write_bytes(
        struct.pack("<I", len(index) + len(masks)) + zlib.compress(index + masks, 9)
    )
