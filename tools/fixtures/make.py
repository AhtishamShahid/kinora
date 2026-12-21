#!/usr/bin/env python3
"""Generate the parity fixture corpus into parity/fixtures/.

Needs: python-pptx + Pillow (the upstream venv has both) and LibreOffice (`soffice`).
The outputs are committed: LibreOffice embeds timestamps, so regenerating changes bytes.
Only rerun this when the corpus itself must change, then re-record the goldens.

    <venv>/bin/python tools/fixtures/make.py
"""
from __future__ import annotations

import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont
from pptx import Presentation
from pptx.util import Inches, Pt

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "parity" / "fixtures"
FONT_DIR = Path("/usr/share/fonts/truetype/liberation")

REPORT_HTML = """<html><body>
<h1>Coffee Market Report 2026</h1>
<p>Global coffee consumption grew 3.2 percent year over year, led by ready-to-drink products.</p>
<h2>Key findings</h2>
<ul><li>Specialty coffee now accounts for 41 percent of retail value.</li>
<li>Subscription sales doubled in the Asia Pacific region.</li>
<li>Average arabica prices rose 18 percent.</li></ul>
<h2>Regional volume</h2>
<table border="1"><tr><th>Region</th><th>Volume (Mt)</th><th>Growth</th></tr>
<tr><td>Europe</td><td>3.4</td><td>1.1%</td></tr>
<tr><td>North America</td><td>1.9</td><td>2.7%</td></tr>
<tr><td>Asia Pacific</td><td>2.2</td><td>6.8%</td></tr></table>
<p>Outlook: we expect steady growth driven by cold brew and capsule formats.</p>
</body></html>"""

CSV = "Region,Volume,Growth\nEurope,3.4,1.1\nNorth America,1.9,2.7\nAsia Pacific,2.2,6.8\n"


def soffice(src: Path, fmt: str, outdir: Path) -> Path:
    subprocess.run(["soffice", "--headless", "--convert-to", fmt, "--outdir", str(outdir), str(src)],
                   check=True, capture_output=True)
    return outdir / (src.stem + "." + fmt.split(":")[0])


def text_image(lines: list[str], size=(1200, 700)) -> Image.Image:
    img = Image.new("RGB", size, "white")
    d = ImageDraw.Draw(img)
    font = ImageFont.truetype(str(FONT_DIR / "LiberationSans-Regular.ttf"), 44)
    for i, line in enumerate(lines):
        d.text((60, 60 + i * 70), line, fill="black", font=font)
    return img


def deck(path: Path) -> None:
    prs = Presentation()
    prs.slide_width, prs.slide_height = Inches(13.333), Inches(7.5)
    for title, bullets in [
        ("Coffee Market 2026", ["Overview for the leadership team"]),
        ("Key findings", ["Specialty is 41% of value", "Subscriptions doubled in APAC", "Arabica up 18%"]),
        ("Next steps", ["Expand cold brew", "Pilot capsule subscriptions"]),
    ]:
        s = prs.slides.add_slide(prs.slide_layouts[1])
        s.shapes.title.text = title
        tf = s.placeholders[1].text_frame
        tf.text = bullets[0]
        for b in bullets[1:]:
            tf.add_paragraph().text = b
        for p in tf.paragraphs:
            for r in p.runs:
                r.font.name = "Liberation Serif"
                r.font.size = Pt(24)
        s.notes_slide.notes_text_frame.text = f"Speaker notes for {title}"
    box = prs.slides[0].shapes.add_textbox(Inches(1), Inches(5), Inches(6), Inches(1))
    box.text_frame.text = "Custom font sample"
    box.text_frame.paragraphs[0].runs[0].font.name = "Parity Display"
    prs.save(path)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        (tmp / "report.html").write_text(REPORT_HTML)
        for fmt, name in [("docx:MS Word 2007 XML", "report.docx"), ("odt", "report.odt"),
                          ("pdf:writer_pdf_Export", "report.pdf"), ("doc:MS Word 97", "report.doc")]:
            shutil.copy(soffice(tmp / "report.html", fmt, tmp), OUT / name)
        (tmp / "table.csv").write_text(CSV)
        for fmt in ["xlsx", "ods", "xls"]:
            shutil.copy(soffice(tmp / "table.csv", fmt, tmp), OUT / f"table.{fmt}")
        deck(tmp / "deck.pptx")
        shutil.copy(tmp / "deck.pptx", OUT / "deck.pptx")
        for fmt in ["odp", "ppt"]:
            shutil.copy(soffice(tmp / "deck.pptx", fmt, tmp), OUT / f"deck.{fmt}")
    (OUT / "table.csv").write_text(CSV)
    (OUT / "table.tsv").write_text(CSV.replace(",", "\t"))
    (OUT / "notes.md").write_text("# Launch notes\n\n- Cold brew launch in March\n- Budget: 1.2M\n")
    (OUT / "notes.txt").write_text("Launch notes. Cold brew launch in March. Budget 1.2M.\n")
    scan = text_image(["Scanned memo", "Cold brew sales rose 22 percent.", "Approve the Q3 budget."])
    scan.save(OUT / "scanned.pdf", "PDF", resolution=150)
    scan.save(OUT / "memo.png")
    Image.new("RGB", (640, 360), (32, 96, 160)).save(OUT / "photo.jpg", quality=90)
    shutil.copy(FONT_DIR / "LiberationSerif-Regular.ttf", OUT / "ParityDisplay-Regular.ttf")
    for f in sorted(OUT.iterdir()):
        print(f"{f.stat().st_size:>8}  {f.name}")


if __name__ == "__main__":
    main()
