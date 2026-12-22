"""Generates image test cases for the Pillow-equivalent decoder
(GIF/BMP/TIFF/WebP/PNG/JPEG variants: palettes, transparency, 16-bit,
CMYK, multi-frame, compression schemes, EXIF orientation).

Usage: python3 tools/documents/gen_image_cases.py <outdir>
(needs Pillow; some BMP variants use ImageMagick `convert` when installed).
"""
import io
import pathlib
import shutil
import subprocess
import sys

from PIL import Image, ImageDraw, ImageFont

OUT = pathlib.Path(sys.argv[1])
OUT.mkdir(parents=True, exist_ok=True)


def font(size):
    for p in ["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"]:
        if pathlib.Path(p).exists():
            return ImageFont.truetype(p, size)
    return ImageFont.load_default()


def base(w=360, h=140, text="Quarterly revenue 42%", bg=(250, 248, 240), fg=(20, 30, 90)):
    im = Image.new("RGB", (w, h), bg)
    d = ImageDraw.Draw(im)
    d.text((12, 20), text, fill=fg, font=font(26))
    d.text((12, 70), "Second line 2026", fill=(160, 20, 20), font=font(22))
    d.rectangle([w - 60, h - 40, w - 10, h - 10], fill=(30, 160, 60))
    return im


def alpha_version(im):
    rgba = im.convert("RGBA")
    px = rgba.load()
    for y in range(rgba.height):
        for x in range(rgba.width):
            r, g, b, _ = px[x, y]
            a = 255 if (r + g + b) < 600 else (x * 255 // rgba.width)
            px[x, y] = (r, g, b, a)
    return rgba


def exif_with_orientation(o):
    ex = Image.Exif()
    ex[0x0112] = o
    return ex


def save(name, im, **kw):
    im.save(OUT / name, **kw)


rgb = base()
rgba = alpha_version(rgb)
gray = rgb.convert("L")
pal = rgb.convert("P", palette=Image.Palette.ADAPTIVE, colors=64)

# PNG
save("png-rgb.png", rgb)
save("png-rgba.png", rgba)
save("png-gray.png", gray)
save("png-la.png", rgba.convert("LA"))
save("png-palette.png", pal)
save("png-palette-trns.png", pal, transparency=0)
save("png-gray-trns.png", gray, transparency=250)
save("png-rgb-trns.png", rgb, transparency=(250, 248, 240))
gray16 = Image.frombytes("I;16", gray.size, b"".join((v * 257).to_bytes(2, "little") for v in gray.tobytes()))
save("png-gray16.png", gray16)
save("png-1bit.png", gray.point(lambda v: 255 if v > 128 else 0).convert("1"))
save("png-exif6.png", rgb, exif=exif_with_orientation(6))

# GIF
save("gif-palette.gif", pal)
save("gif-trns.gif", pal, transparency=0)
save("gif-gray.gif", gray.convert("P", palette=Image.Palette.ADAPTIVE, colors=32).convert("L"))
frames = [base(text="First frame text"), base(text="Second frame shown later")]
frames[0].save(OUT / "gif-animated.gif", save_all=True, append_images=frames[1:], duration=200, loop=0)
save("gif-interlaced.gif", pal, interlace=True)
save("gif-alpha-quantized.gif", rgba)

# BMP
save("bmp-24.bmp", rgb)
save("bmp-8.bmp", pal)
save("bmp-gray.bmp", gray)
save("bmp-1.bmp", gray.point(lambda v: 255 if v > 128 else 0).convert("1"))
save("bmp-32-rgba.bmp", rgba)
if shutil.which("convert"):
    src = OUT / "png-rgb.png"
    for name, args in [
        ("bmp-rle8.bmp", ["-colors", "200", "-compress", "RLE", "BMP3:"]),
        ("bmp-4.bmp", ["-colors", "16", "BMP3:"]),
        ("bmp-565.bmp", ["-define", "bmp:subtype=RGB565", ""]),
        ("bmp-v5-alpha.bmp", ["-alpha", "set", "-channel", "A", "-evaluate", "set", "60%", "+channel", "BMP:"]),
        ("bmp-v3-32.bmp", ["-alpha", "set", "BMP3:"]),
    ]:
        *opts, prefix = args
        subprocess.run(["convert", str(OUT / "png-rgba.png" if "alpha" in name else src), *opts, prefix + str(OUT / name)], check=True)

# TIFF
save("tif-rgb-raw.tif", rgb)
save("tif-rgb-lzw.tif", rgb, compression="tiff_lzw")
save("tif-rgb-deflate.tif", rgb, compression="tiff_adobe_deflate")
save("tif-rgb-jpeg.tif", rgb, compression="jpeg")
save("tif-rgb-packbits.tif", rgb, compression="packbits")
save("tif-rgba.tif", rgba)
save("tif-gray.tif", gray)
save("tif-1bit-g4.tif", gray.point(lambda v: 255 if v > 128 else 0).convert("1"), compression="group4")
save("tif-palette.tif", pal)
save("tif-cmyk.tif", rgb.convert("CMYK"))
save("tif-gray16.tiff", gray16)
rgb.save(OUT / "tif-multipage.tif", save_all=True, append_images=[base(text="Page two")])
save("tif-orient6.tif", rgb, exif=exif_with_orientation(6))

# WebP
save("webp-lossy.webp", rgb, quality=80)
save("webp-lossless.webp", rgb, lossless=True)
save("webp-alpha-lossless.webp", rgba, lossless=True)
save("webp-alpha-lossy.webp", rgba, quality=80)
frames[0].save(OUT / "webp-animated.webp", save_all=True, append_images=frames[1:], duration=200, lossless=True)
save("webp-exif6.webp", rgb, lossless=True, exif=exif_with_orientation(6))

# JPEG
save("jpg-baseline.jpg", rgb, quality=90)
save("jpg-progressive.jpg", rgb, quality=90, progressive=True)
save("jpg-444.jpg", rgb, quality=90, subsampling=0)
save("jpg-gray.jpg", gray, quality=90)
save("jpg-cmyk.jpg", rgb.convert("CMYK"), quality=90)
save("jpg-exif3.jpg", rgb, quality=90, exif=exif_with_orientation(3))
save("jpg-exif8.jpg", rgb, quality=90, exif=exif_with_orientation(8))
# Edge cases
save("png-gray4.png", gray.point(lambda v: v // 17 * 17), bits=4)
save("png-palette4.png", rgb.convert("P", palette=Image.Palette.ADAPTIVE, colors=16), bits=4)
if shutil.which("convert"):
    for name, args in [
        ("gif-offset-frame.gif", [str(OUT / "png-rgb.png"), "-crop", "200x80+50+30", "-set", "page", "360x140+50+30", "-background", "red"]),
        ("gif-offset-trns.gif", [str(OUT / "png-rgba.png"), "-crop", "200x80+50+30", "-set", "page", "360x140+50+30"]),
        ("png-rgba16.png", [str(OUT / "png-rgba.png"), "-depth", "16", "PNG64:"]),
        ("png-rgb16.png", [str(OUT / "png-rgb.png"), "-depth", "16", "PNG48:"]),
        ("tif-assoc-alpha.tif", [str(OUT / "png-rgba.png"), "-define", "tiff:alpha=associated"]),
        ("tif-gray-alpha.tif", [str(OUT / "png-la.png"), "-type", "GrayscaleAlpha"]),
        ("bmp-rle4.bmp", [str(OUT / "png-rgb.png"), "-colors", "16", "-compress", "RLE", "BMP3:"]),
        ("jpg-cmyk-im.jpg", [str(OUT / "png-rgb.png"), "-colorspace", "CMYK"]),
        ("webp-im-alpha.webp", [str(OUT / "png-rgba.png"), "-quality", "75"]),
    ]:
        *a, last = args
        dst = OUT / name
        if last.endswith(":"):
            subprocess.run(["convert", *a, last + str(dst)], check=True)
        else:
            subprocess.run(["convert", *args, str(dst)], check=True)
print("\n".join(sorted(p.name for p in OUT.iterdir())))
