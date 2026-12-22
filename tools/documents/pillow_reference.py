"""Dumps what upstream's DocumentConversionService.convert_image_to_png
feeds ImageMagick, as raw RGB, to check the Rust decoder against Pillow.

Usage: python3 tools/documents/pillow_reference.py <images dir> <out dir> [--png]
Writes <out>/<name>.rgb = b"<w> <h>\\n" + RGB bytes (or, with --png, the
<stem>.png upstream hands to LiteParse), and prints the modes.
"""
import pathlib
import sys

from PIL import Image, ImageOps

src, out = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
out.mkdir(parents=True, exist_ok=True)
for f in sorted(src.iterdir()):
    try:
        with Image.open(f) as image:
            image.seek(0)
            mode0 = image.mode
            converted = ImageOps.exif_transpose(image)
            if converted.mode in ("RGBA", "LA") or (converted.mode == "P" and "transparency" in converted.info):
                rgba = converted.convert("RGBA")
                background = Image.new("RGB", rgba.size, (255, 255, 255))
                background.paste(rgba, mask=rgba.getchannel("A"))
                converted = background
            elif converted.mode != "RGB":
                converted = converted.convert("RGB")
            if "--png" in sys.argv:
                converted.save(out / (f.name + ".png"), format="PNG")
            else:
                (out / (f.name + ".rgb")).write_bytes(b"%d %d\n" % converted.size + converted.tobytes())
            print(f"{f.name}: {image.format} {mode0} {getattr(image, 'n_frames', 1)} frames {sorted(k for k in image.info if k in ('transparency',))}")
    except Exception as e:  # noqa: BLE001
        print(f"{f.name}: ERROR {type(e).__name__}: {e}")
