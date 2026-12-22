"""PDFs and images that exercise the two OCR-related deviations
(documents-ocr-engine, documents-scanned-probe): scanned pages at several
rotations, text pages with embedded text images, vector-only lettering,
and pages around the 50-character scanned threshold.

Usage: python3 tools/documents/gen_ocr_cases.py <outdir>   (needs Pillow, reportlab)
"""
import pathlib
import sys

from PIL import Image, ImageDraw, ImageFont
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

OUT = pathlib.Path(sys.argv[1])
OUT.mkdir(parents=True, exist_ok=True)
FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"


def text_image(lines, w=1200, h=500, size=48):
    im = Image.new("RGB", (w, h), "white")
    d = ImageDraw.Draw(im)
    f = ImageFont.truetype(FONT, size)
    for i, line in enumerate(lines):
        d.text((40, 40 + i * (size + 30)), line, fill="black", font=f)
    return im


memo = text_image(["Board memo", "Revenue grew 14 percent.", "Hire two engineers."])

# Scanned pages, upright and rotated (tesseract.js rotateAuto vs none).
for angle in (0, 90, 180, 270):
    path = OUT / f"scan-rot{angle}.pdf"
    im = memo.rotate(angle, expand=True)
    c = canvas.Canvas(str(path), pagesize=(im.width * 72 / 150, im.height * 72 / 150))
    c.drawImage(ImageReader(im), 0, 0, im.width * 72 / 150, im.height * 72 / 150)
    c.save()
    im.save(OUT / f"img-rot{angle}.png")

# Text page with a captioned figure image.
c = canvas.Canvas(str(OUT / "text-plus-image.pdf"), pagesize=(612, 792))
c.setFont("Helvetica", 14)
for i, line in enumerate(["Quarterly report", "This page has real text and a figure below.", "The figure contains its own words."]):
    c.drawString(72, 720 - i * 22, line)
c.drawImage(ImageReader(text_image(["Figure 2: Sales by region", "North 40 South 25"], 1000, 260, 44)), 72, 380, 450, 117)
c.save()

# Vector-only lettering (no fonts): pdfium renders it, the port does not draw paths.
c = canvas.Canvas(str(OUT / "vector-letters.pdf"), pagesize=(612, 792))
c.setFillColorRGB(0, 0, 0)
t = c.beginText(72, 600)
t.setFont("Helvetica-Bold", 64)
t.setTextRenderMode(7)  # clip only: invisible text...
c.drawText(t)
p = c.beginPath()
for x0, strokes in [(72, [(0, 0, 12, 100), (48, 0, 12, 100), (0, 44, 60, 12)]), (160, [(24, 0, 12, 100)]), (220, [(0, 0, 12, 100), (0, 0, 60, 12), (0, 88, 60, 12), (0, 44, 40, 12)])]:
    for x, y, w, h in strokes:
        p.rect(x0 + x, 500 + y, w, h)
c.drawPath(p, fill=1, stroke=0)
c.drawString(72, 300, "Only this line is real text.")
c.save()

# Around the scanned threshold: a few real characters plus a scanned image.
for n in (10, 45, 49, 50, 55):
    c = canvas.Canvas(str(OUT / f"threshold-{n}.pdf"), pagesize=(612, 792))
    c.setFont("Helvetica", 12)
    c.drawString(72, 740, ("abcdefghij" * 10)[:n])
    c.drawImage(ImageReader(memo), 72, 300, 480, 200)
    c.save()
# Same with spaces and ligature-like characters pdfminer/pdf.js may count differently.
c = canvas.Canvas(str(OUT / "threshold-spaces.pdf"), pagesize=(612, 792))
c.setFont("Helvetica", 12)
c.drawString(72, 740, "a b c d e f g h i j k l m n o p q r s t u v w x y z A B")
c.drawImage(ImageReader(memo), 72, 300, 480, 200)
c.save()
print("\n".join(sorted(p.name for p in OUT.iterdir())))
