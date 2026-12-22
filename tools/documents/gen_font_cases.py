"""Generates PDFs exercising pdf.js font paths the Rust port must match:
predefined CJK CMaps (UCS2 toUnicode, vertical, usecmap, ToUnicode by name),
the GBK simple-font special case, non-embedded CIDFontType2 glyph maps,
Type1 charstring widths and CFF / OpenType-CFF builtin encodings.

Usage (needs fontTools; system Type1 and Inter OTF fonts):
  python tools/documents/gen_font_cases.py <outdir>
"""
import io
import pathlib
import sys
import zlib

from fontTools import subset
from fontTools.ttLib import TTFont

OUT = pathlib.Path(sys.argv[1])
OUT.mkdir(parents=True, exist_ok=True)
TYPE1 = pathlib.Path("/usr/share/fonts/X11/Type1/c0648bt_.pfb")
OTF = pathlib.Path("/usr/share/fonts/opentype/inter/Inter-Regular.otf")


class Pdf:
    def __init__(self):
        self.objs = []

    def add(self, body):
        self.objs.append(body)
        return len(self.objs)

    def stream(self, data, extra=b"", compress=True):
        if compress:
            data = zlib.compress(data)
            extra += b" /Filter /FlateDecode"
        return self.add(b"<< /Length %d%s >>\nstream\n" % (len(data), extra) + data + b"\nendstream")

    def save(self, path, fonts, content):
        res = b" ".join(b"/F%d %d 0 R" % (i + 1, f) for i, f in enumerate(fonts))
        c = self.stream(content)
        page = self.add(b"<< /Type /Page /Parent 0 0 R /MediaBox [0 0 612 792] /Resources << /Font << " + res + b" >> >> /Contents %d 0 R >>" % c)
        pages = self.add(b"<< /Type /Pages /Kids [%d 0 R] /Count 1 >>" % page)
        self.objs[page - 1] = self.objs[page - 1].replace(b"/Parent 0 0 R", b"/Parent %d 0 R" % pages)
        cat = self.add(b"<< /Type /Catalog /Pages %d 0 R >>" % pages)
        out = io.BytesIO()
        out.write(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        offs = []
        for i, o in enumerate(self.objs):
            offs.append(out.tell())
            out.write(b"%d 0 obj\n" % (i + 1) + o + b"\nendobj\n")
        x = out.tell()
        out.write(b"xref\n0 %d\n0000000000 65535 f \n" % (len(self.objs) + 1))
        for o in offs:
            out.write(b"%010d 00000 n \n" % o)
        out.write(b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(self.objs) + 1, cat, x))
        (OUT / path).write_bytes(out.getvalue())


def type0(pdf, encoding, registry, ordering, base=b"/KozMinPro-Regular", sub=b"/CIDFontType0", tounicode=None, extra=b""):
    desc = pdf.add(b"<< /Type /FontDescriptor /FontName " + base + b" /Flags 4 /FontBBox [0 -200 1000 900] /ItalicAngle 0 /Ascent 880 /Descent -120 /CapHeight 700 /StemV 80 >>")
    info = b"<< /Registry (%s) /Ordering (%s) /Supplement 2 >>" % (registry, ordering) if registry else b""
    cid = pdf.add(b"<< /Type /Font /Subtype " + sub + b" /BaseFont " + base + (b" /CIDSystemInfo " + info if info else b"") + b" /FontDescriptor %d 0 R /DW 1000 %s>>" % (desc, extra))
    tu = b" /ToUnicode " + tounicode if tounicode else b""
    return pdf.add(b"<< /Type /Font /Subtype /Type0 /BaseFont " + base + b" /Encoding " + encoding + b" /DescendantFonts [%d 0 R]" % cid + tu + b" >>")


def hexs(b):
    return b"<" + b.hex().encode() + b">"


def lines(*rows, size=24, vertical=False):
    out = b"BT /F1 %d Tf\n" % size
    for i, row in enumerate(rows):
        if vertical:
            out += b"1 0 0 1 %d 700 Tm %s Tj\n" % (100 + i * 60, row)
        else:
            out += b"1 0 0 1 72 %d Tm %s Tj\n" % (700 - i * 40, row)
    return out + b"ET"


def cjk():
    p = Pdf()
    f = type0(p, b"/UniJIS-UCS2-H", b"Adobe", b"Japan1")
    p.save("cjk-unijis.pdf", [f], lines(hexs("あいうえお".encode("utf-16-be")), hexs("日本語のテキスト 123".encode("utf-16-be"))))

    p = Pdf()
    f = type0(p, b"/Identity-H", b"Adobe", b"Japan1")
    cids = [843, 845, 847, 1200, 1201, 2000, 3000, 17, 18, 19]
    p.save("cjk-identity-japan1.pdf", [f], lines(hexs(b"".join(c.to_bytes(2, "big") for c in cids))))

    p = Pdf()
    f = type0(p, b"/UniKS-UCS2-V", b"Adobe", b"Korea1", base=b"/HYSMyeongJo-Medium")
    p.save("cjk-uniks-vertical.pdf", [f], lines(hexs("한국어".encode("utf-16-be")), hexs("텍스트".encode("utf-16-be")), vertical=True))

    p = Pdf()
    cm = b"""/CIDInit /ProcSet findresource begin 12 dict begin begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (GB1) /Supplement 2 >> def
/CMapName /Custom-GB def /CMapType 1 def
/GBK-EUC-H usecmap
1 begincidchar <d6d0> 1000 endcidchar
endcmap CMapName currentdict /CMap defineresource pop end end"""
    enc = p.stream(cm)
    f = type0(p, b"%d 0 R" % enc, b"Adobe", b"GB1", base=b"/STSong-Light")
    p.save("cjk-gb-usecmap.pdf", [f], lines(hexs("中文文本".encode("gbk")), hexs("你好世界".encode("gbk"))))

    p = Pdf()
    f = type0(p, b"/ETen-B5-H", b"Adobe", b"CNS1", base=b"/MSung-Light")
    p.save("cjk-cns-big5.pdf", [f], lines(hexs("繁體中文".encode("big5")), hexs("ABC".encode("big5"))))

    p = Pdf()
    f = type0(p, b"/UniGB-UCS2-H", b"Adobe", b"GB1", base=b"/STSong-Light", tounicode=b"/UniGB-UCS2-H")
    p.save("cjk-tounicode-name.pdf", [f], lines(hexs("简体中文".encode("utf-16-be"))))

    p = Pdf()
    f = type0(p, b"/UniJIS-UCS2-H", None, None)
    p.save("cjk-no-cidsysteminfo.pdf", [f], lines(hexs("あいう".encode("utf-16-be"))))

    p = Pdf()
    f = type0(p, b"/No-Such-CMap", b"Adobe", b"Japan1")
    p.save("cjk-unknown-cmap.pdf", [f], lines(hexs("あいう".encode("utf-16-be"))))

    # GBK font name on a simple non-embedded WinAnsi font.
    p = Pdf()
    desc = p.add(b"<< /Type /FontDescriptor /FontName /#CB#CE#CC#E5 /Flags 32 /FontBBox [0 -200 1000 900] /ItalicAngle 0 /Ascent 880 /Descent -120 /StemV 80 >>")
    f = p.add(b"<< /Type /Font /Subtype /TrueType /BaseFont /#CB#CE#CC#E5 /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 255 /FontDescriptor %d 0 R >>" % desc)
    p.save("gbk-simple-font.pdf", [f], lines(hexs("中文字体".encode("gbk")), b"(Latin text)"))

    # Non-embedded CIDFontType2 named like a standard font: glyph-id maps.
    for name, cids in [(b"/Calibri", [4, 5, 17, 18, 258, 271, 282]), (b"/Arial-BoldMT", [36, 37, 38, 68, 69, 70, 3]), (b"/Verdana", [36, 37, 38])]:
        p = Pdf()
        f = type0(p, b"/Identity-H", b"Adobe", b"Identity", base=name, sub=b"/CIDFontType2")
        p.save("cid2-%s.pdf" % name[1:].decode().lower(), [f], lines(hexs(b"".join(c.to_bytes(2, "big") for c in cids))))


def pfb_segments(data):
    segs, i = [], 0
    while i < len(data) and data[i] == 0x80 and data[i + 1] in (1, 2):
        n = int.from_bytes(data[i + 2:i + 6], "little")
        segs.append(data[i + 6:i + 6 + n])
        i += 6 + n
    return segs


def type1_cases():
    s1, s2, *rest = pfb_segments(TYPE1.read_bytes())
    s3 = b"".join(rest)
    for label, widths in [("type1-no-widths", b""), ("type1-partial-widths", b" /FirstChar 32 /LastChar 126 /Widths [291 338 375]")]:
        p = Pdf()
        ff = p.stream(s1 + s2 + s3, b" /Length1 %d /Length2 %d /Length3 %d" % (len(s1), len(s2), len(s3)))
        desc = p.add(b"<< /Type /FontDescriptor /FontName /CharterBT-Roman /Flags 34 /FontBBox [-160 -250 1100 950] /ItalicAngle 0 /Ascent 800 /Descent -200 /StemV 80 /FontFile %d 0 R >>" % ff)
        f = p.add(b"<< /Type /Font /Subtype /Type1 /BaseFont /CharterBT-Roman%s /FontDescriptor %d 0 R >>" % (widths, desc))
        p.save(label + ".pdf", [f], b"BT /F1 20 Tf 72 700 Td (Hello) Tj (World) Tj ( again) Tj 0 -40 Td (Spacing test: ) Tj (abc) Tj (def) Tj ET")

    # Encrypted-in-hex (PFA style) eexec section.
    p = Pdf()
    ff = p.stream(s1 + s2.hex().encode() + b"\n" + s3, b" /Length1 %d /Length2 %d /Length3 %d" % (len(s1), len(s2) * 2 + 1, len(s3)))
    desc = p.add(b"<< /Type /FontDescriptor /FontName /CharterBT-Roman /Flags 34 /FontBBox [-160 -250 1100 950] /ItalicAngle 0 /Ascent 800 /Descent -200 /StemV 80 /FontFile %d 0 R >>" % ff)
    f = p.add(b"<< /Type /Font /Subtype /Type1 /BaseFont /CharterBT-Roman /FontDescriptor %d 0 R >>" % desc)
    p.save("type1-hex-eexec.pdf", [f], b"BT /F1 20 Tf 72 700 Td (Hex) Tj (Eexec) Tj ET")


def cff_cases():
    font = TTFont(str(OTF))
    opts = subset.Options()
    opts.notdef_outline = True
    opts.name_IDs = ["*"]
    sub = subset.Subsetter(opts)
    sub.populate(text="ABCDEFGHabcdefgh XYZ")
    sub.subset(font)
    cff = font["CFF "].cff
    top = cff.topDictIndex[0]
    order = font.getGlyphOrder()
    names = {g for g in order}
    # Custom encoding: 'A'..'H' at their ASCII codes, 'a'..'h' swapped into 0x80.., X at 0x41+32.
    enc = [".notdef"] * 256
    for ch in "ABCDEFGHXYZ":
        if ch in names:
            enc[ord(ch)] = ch
    for i, ch in enumerate("abcdefgh"):
        if ch in names:
            enc[0x80 + i] = ch
    enc[0x20] = "space" if "space" in names else ".notdef"
    top.Encoding = enc
    otf = io.BytesIO()
    font.save(otf)
    otf = otf.getvalue()
    raw = TTFont(io.BytesIO(otf))["CFF "].compile(TTFont(io.BytesIO(otf)))
    content = b"BT /F1 24 Tf 72 700 Td (ABCDEFGH) Tj 0 -40 Td <8081828384858687> Tj 0 -40 Td (XYZ ABC) Tj ET"
    for label, data, sub_ in [("cff-type1c", raw, b"/Type1C"), ("otf-cff", otf, b"/OpenType")]:
        for flags in (32, 4):
            p = Pdf()
            ff = p.stream(data, b" /Subtype " + sub_)
            desc = p.add(b"<< /Type /FontDescriptor /FontName /Inter-Regular /Flags %d /FontBBox [-700 -500 2500 2000] /ItalicAngle 0 /Ascent 900 /Descent -200 /StemV 80 /FontFile3 %d 0 R >>" % (flags, ff))
            f = p.add(b"<< /Type /Font /Subtype /Type1 /BaseFont /Inter-Regular /FontDescriptor %d 0 R >>" % desc)
            p.save("%s-%s.pdf" % (label, "symbolic" if flags == 4 else "nonsymbolic"), [f], content)


cjk()
type1_cases()
cff_cases()
print("\n".join(sorted(x.name for x in OUT.iterdir())))
