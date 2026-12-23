"""Generate the python-pptx probe corpus for the pptx-to-json reader.

Each deck covers one feature area, one probe per slide. Raw DrawingML is
injected where python-pptx has no API. The decks are written to
<out> (default: crates/presenton-pptx/tests/reader/corpus) and recorded with
record.mjs.

    <venv>/bin/python tools/goldens/pptx-to-json/make_probes.py [--out DIR]

Determinism: zip entry timestamps are pinned and docProps are fixed, so the
same script yields the same bytes.
"""

from __future__ import annotations

import argparse
import copy
import io
import struct
import zipfile
from pathlib import Path

from lxml import etree
from PIL import Image
from pptx import Presentation
from pptx.chart.data import BubbleChartData, CategoryChartData, XyChartData
from pptx.dml.color import RGBColor
from pptx.enum.chart import XL_CHART_TYPE, XL_LEGEND_POSITION, XL_LABEL_POSITION
from pptx.enum.dml import MSO_THEME_COLOR
from pptx.enum.shapes import MSO_CONNECTOR, MSO_SHAPE
from pptx.enum.text import MSO_ANCHOR, MSO_AUTO_SIZE, PP_ALIGN
from pptx.oxml.ns import qn
from pptx.util import Emu, Inches, Pt

ROOT = Path(__file__).resolve().parents[3]
NS = {
    "a": "http://schemas.openxmlformats.org/drawingml/2006/main",
    "p": "http://schemas.openxmlformats.org/presentationml/2006/main",
    "r": "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
}
NSDECL = 'xmlns:a="{a}" xmlns:p="{p}" xmlns:r="{r}"'.format(**NS)


# ----------------------------------------------------------------- helpers

def png_bytes(w=64, h=48, mode="RGB", seed=0):
    img = Image.new(mode, (w, h))
    px = img.load()
    for y in range(h):
        for x in range(w):
            r, g, b = (x * 4 + seed) % 256, (y * 5 + seed * 3) % 256, (x + y + seed * 7) % 256
            px[x, y] = (r, g, b, (x * 255) // max(1, w - 1)) if mode == "RGBA" else (r, g, b)
    buf = io.BytesIO()
    img.save(buf, "PNG")
    return buf.getvalue()


def jpeg_bytes(w=80, h=40, seed=1):
    img = Image.new("RGB", (w, h), (200, 60 + seed, 30))
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=80)
    return buf.getvalue()


def gif_bytes():
    img = Image.new("P", (20, 20), 3)
    buf = io.BytesIO()
    img.save(buf, "GIF")
    return buf.getvalue()


def new_deck(width=Inches(13.333), height=Inches(7.5)):
    prs = Presentation()
    prs.slide_width, prs.slide_height = width, height
    return prs


def blank(prs, layout=6):
    return prs.slides.add_slide(prs.slide_layouts[layout])


def frag(xml):
    return etree.fromstring(f"<root {NSDECL}>{xml}</root>")[0]


def add_xml(slide, xml):
    """Append a raw shape (p:sp / p:grpSp / p:cxnSp / p:pic) to the slide."""
    el = frag(xml)
    slide.shapes._spTree.append(el)
    return el


_ids = [1000]


def nid():
    _ids[0] += 1
    return _ids[0]


def sp(name, x, y, w, h, geom="rect", sppr_extra="", body=None, rot=0, flip="", av=""):
    rot_attr = f' rot="{rot}"' if rot else ""
    body_xml = body if body is not None else ""
    geom_xml = geom if geom.startswith("<") else f'<a:prstGeom prst="{geom}"><a:avLst>{av}</a:avLst></a:prstGeom>'
    return (
        f'<p:sp><p:nvSpPr><p:cNvPr id="{nid()}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>'
        f'<p:spPr><a:xfrm{rot_attr}{flip}><a:off x="{x}" y="{y}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm>'
        f"{geom_xml}{sppr_extra}</p:spPr>{body_xml}</p:sp>"
    )


def txbody(paras, body_pr="", lst=""):
    return f'<p:txBody><a:bodyPr {body_pr}/><a:lstStyle>{lst}</a:lstStyle>{paras}</p:txBody>'


def para(runs, ppr=""):
    return f"<a:p>{ppr}{runs}</a:p>"


def run(text, rpr=""):
    lang = "" if "lang=" in rpr else 'lang="en-US" '
    return f'<a:r><a:rPr {lang}{rpr}/><a:t>{text}</a:t></a:r>'


def run_x(text, attrs="", inner=""):
    return f'<a:r><a:rPr lang="en-US" {attrs}>{inner}</a:rPr><a:t>{text}</a:t></a:r>'


SOLID = lambda c: f'<a:solidFill><a:srgbClr val="{c}"/></a:solidFill>'  # noqa: E731
LN = lambda w, c, extra="": f'<a:ln w="{w}"><a:solidFill><a:srgbClr val="{c}"/></a:solidFill>{extra}</a:ln>'  # noqa: E731
E = 12700  # EMU per point
IN = 914400


def add_text(slide, text, x=1, y=1, w=6, h=1, size=None, font=None, **kw):
    tb = slide.shapes.add_textbox(Inches(x), Inches(y), Inches(w), Inches(h))
    r = tb.text_frame.paragraphs[0].add_run()
    r.text = text
    if size:
        r.font.size = Pt(size)
    if font:
        r.font.name = font
    return tb


# ----------------------------------------------------------------- decks

def deck_text(out):
    prs = new_deck()
    # 1 plain runs with properties
    s = blank(prs)
    tb = s.shapes.add_textbox(Inches(0.5), Inches(0.5), Inches(8), Inches(2))
    tf = tb.text_frame
    p = tf.paragraphs[0]
    for text, kw in [("Plain ", {}), ("bold ", {"bold": True}), ("italic ", {"italic": True}),
                     ("underline ", {"underline": True}), ("red ", {"color": "FF0000"}),
                     ("big", {"size": 40}), (" font", {"name": "Georgia"})]:
        r = p.add_run()
        r.text = text
        f = r.font
        if kw.get("bold"):
            f.bold = True
        if kw.get("italic"):
            f.italic = True
        if kw.get("underline"):
            f.underline = True
        if "color" in kw:
            f.color.rgb = RGBColor.from_string(kw["color"])
        if "size" in kw:
            f.size = Pt(kw["size"])
        if "name" in kw:
            f.name = kw["name"]
    p2 = tf.add_paragraph()
    p2.text = "Second paragraph centred"
    p2.alignment = PP_ALIGN.CENTER
    p3 = tf.add_paragraph()
    p3.text = "Third right"
    p3.alignment = PP_ALIGN.RIGHT
    p4 = tf.add_paragraph()
    p4.text = "Justified paragraph with enough words to wrap around the box at least once or twice."
    p4.alignment = PP_ALIGN.JUSTIFY
    # 2 alignment / anchors / insets / autofit / wrap
    s = blank(prs)
    for i, (anchor, auto, wrap) in enumerate([(MSO_ANCHOR.TOP, MSO_AUTO_SIZE.NONE, True),
                                              (MSO_ANCHOR.MIDDLE, MSO_AUTO_SIZE.SHAPE_TO_FIT_TEXT, False),
                                              (MSO_ANCHOR.BOTTOM, MSO_AUTO_SIZE.TEXT_TO_FIT_SHAPE, True)]):
        tb = s.shapes.add_textbox(Inches(0.5 + i * 4), Inches(1), Inches(3.5), Inches(3))
        tf = tb.text_frame
        tf.text = f"Anchor {i} text"
        tf.vertical_anchor = anchor
        tf.auto_size = auto
        tf.word_wrap = wrap
        tf.margin_left, tf.margin_top = Inches(0.3), Inches(0.2)
        tf.margin_right, tf.margin_bottom = Inches(0.05), Inches(0)
    # 3 raw run attributes: strike, baseline, caps, spacing, highlight, hyperlink, br, field, tab
    s = blank(prs)
    runs = (run("strike ", 'strike="sngStrike"') + run("dbl ", 'strike="dblStrike"') + run("sup", 'baseline="30000"')
            + run("sub ", 'baseline="-25000"') + run("caps ", 'cap="all"') + run("small ", 'cap="small"')
            + run("spaced ", 'spc="300"') + run_x("hl ", "", '<a:highlight><a:srgbClr val="FFFF00"/></a:highlight>')
            + '<a:br><a:rPr lang="en-US"/></a:br>' + run("after break") + '<a:fld id="{B6F15528-21DE-4FAA-801E-634DDDAF4B2B}" type="slidenum"><a:rPr lang="en-US"/><a:t>3</a:t></a:fld>'
            + run("\ttabbed") + run("u-dbl ", 'u="dbl"') + run("ital-b", 'b="1" i="1"'))
    add_xml(s, sp("Raw Runs", IN, IN, 8 * IN, 2 * IN, sppr_extra="<a:noFill/>",
                  body=txbody(para(runs), 'wrap="square" rtlCol="0"')))
    # 4 paragraph spacing / line spacing / indent / levels
    s = blank(prs)
    ps = (para(run("lnSpc 150%"), '<a:pPr><a:lnSpc><a:spcPct val="150000"/></a:lnSpc></a:pPr>')
          + para(run("lnSpc 30pt"), '<a:pPr><a:lnSpc><a:spcPts val="3000"/></a:lnSpc></a:pPr>')
          + para(run("spcBef 12pt spcAft 6pt"), '<a:pPr><a:spcBef><a:spcPts val="1200"/></a:spcBef><a:spcAft><a:spcPts val="600"/></a:spcAft></a:pPr>')
          + para(run("spcBef 50%"), '<a:pPr><a:spcBef><a:spcPct val="50000"/></a:spcBef></a:pPr>')
          + para(run("indent level 2"), '<a:pPr lvl="2" marL="914400" indent="-228600"/>')
          + para("", "")
          + para(run("after empty"), '<a:pPr algn="ctr"/>'))
    add_xml(s, sp("Spacing", IN, IN, 8 * IN, 4 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    # 5 empty text box / whitespace / unicode / long text
    s = blank(prs)
    s.shapes.add_textbox(Inches(1), Inches(1), Inches(3), Inches(1))
    add_text(s, "   ", 1, 2.5, 3, 1)
    add_text(s, "Ünïcødé — “quotes” & <tags> 日本語 עברית 😀", 1, 4, 8, 1, size=20)
    add_text(s, " ".join(["Lorem ipsum dolor sit amet."] * 12), 5, 1, 7, 2, size=12)
    # 6 rtl, vertical text, columns, rotated text
    s = blank(prs)
    add_xml(s, sp("Vert", IN, IN, IN, 4 * IN, sppr_extra="<a:noFill/>", body=txbody(para(run("Vertical")), 'vert="vert270" wrap="square"')))
    add_xml(s, sp("Cols", 3 * IN, IN, 6 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(para(run("Two columns of text here")), 'numCol="2" spcCol="91440"')))
    add_xml(s, sp("RTL", 3 * IN, 4 * IN, 6 * IN, IN, sppr_extra="<a:noFill/>", body=txbody(para(run("مرحبا بالعالم", 'lang="ar-SA"'), '<a:pPr algn="r" rtl="1"/>'))))
    add_xml(s, sp("Rotated Text", 9 * IN, 4 * IN, 3 * IN, IN, rot=5400000, sppr_extra="<a:noFill/>", body=txbody(para(run("Rotated 90")))))
    # 7 theme fonts and colours in runs
    s = blank(prs)
    runs = (run_x("major ", "", '<a:latin typeface="+mj-lt"/>')
            + run_x("minor ", "", '<a:latin typeface="+mn-lt"/>')
            + run_x("accent1 ", "", '<a:solidFill><a:schemeClr val="accent1"/></a:solidFill>')
            + run_x("accent2 lum ", "", '<a:solidFill><a:schemeClr val="accent2"><a:lumMod val="75000"/><a:lumOff val="25000"/></a:schemeClr></a:solidFill>')
            + run_x("tx1 ", "", '<a:solidFill><a:schemeClr val="tx1"/></a:solidFill>')
            + run_x("bg1 ", "", '<a:solidFill><a:schemeClr val="bg1"><a:lumMod val="50000"/></a:schemeClr></a:solidFill>')
            + run_x("alpha ", "", '<a:solidFill><a:srgbClr val="0000FF"><a:alpha val="50000"/></a:srgbClr></a:solidFill>')
            + run_x("sys ", "", '<a:solidFill><a:sysClr val="windowText" lastClr="000000"/></a:solidFill>')
            + run_x("prst ", "", '<a:solidFill><a:prstClr val="red"/></a:solidFill>')
            + run_x("hsl ", "", '<a:solidFill><a:hslClr hue="7200000" sat="100000" lum="50000"/></a:solidFill>')
            + run_x("scrgb ", "", '<a:solidFill><a:scrgbClr r="50000" g="20000" b="0"/></a:solidFill>')
            + run_x("tint ", "", '<a:solidFill><a:schemeClr val="accent3"><a:tint val="40000"/></a:schemeClr></a:solidFill>')
            + run_x("shade ", "", '<a:solidFill><a:schemeClr val="accent4"><a:shade val="50000"/></a:schemeClr></a:solidFill>')
            + run_x("ea", "", '<a:latin typeface="Arial"/><a:ea typeface="MS Gothic"/><a:cs typeface="Tahoma"/>')
            + run_x(" gradtext", "", '<a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs><a:gs pos="100000"><a:srgbClr val="0000FF"/></a:gs></a:gsLst><a:lin ang="0" scaled="0"/></a:gradFill>'))
    add_xml(s, sp("Theme Runs", IN, IN, 10 * IN, 3 * IN, sppr_extra="<a:noFill/>", body=txbody(para(runs), 'wrap="square"')))
    # 8 lstStyle in shape + defRPr / endParaRPr
    s = blank(prs)
    lst = '<a:lvl1pPr algn="ctr"><a:defRPr sz="2800" b="1"><a:solidFill><a:srgbClr val="00AA00"/></a:solidFill><a:latin typeface="Verdana"/></a:defRPr></a:lvl1pPr>'
    add_xml(s, sp("LstStyle", IN, IN, 8 * IN, 2 * IN, sppr_extra="<a:noFill/>",
                  body=txbody(para('<a:r><a:rPr lang="en-US"/><a:t>from lstStyle</a:t></a:r><a:endParaRPr lang="en-US" sz="1000"/>'), "", lst)))
    add_xml(s, sp("EndPara Only", IN, 4 * IN, 8 * IN, IN, sppr_extra="<a:noFill/>",
                  body=txbody(para('<a:endParaRPr lang="en-US" sz="4000"/>'))))
    prs.save(out / "text.pptx")


def deck_bullets(out):
    prs = new_deck()
    # 1 buChar, buAutoNum variants, buNone
    s = blank(prs)
    ps = (para(run("char bullet one"), '<a:pPr marL="342900" indent="-342900"><a:buFont typeface="Arial"/><a:buChar char="•"/></a:pPr>')
          + para(run("char bullet two"), '<a:pPr marL="342900" indent="-342900"><a:buFont typeface="Arial"/><a:buChar char="•"/></a:pPr>')
          + para(run("char bullet three"), '<a:pPr marL="342900" indent="-342900"><a:buFont typeface="Arial"/><a:buChar char="•"/></a:pPr>'))
    add_xml(s, sp("Bullets", IN, IN, 6 * IN, 3 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    ps = "".join(para(run(f"numbered {i}"), '<a:pPr marL="457200" indent="-457200"><a:buFont typeface="+mj-lt"/><a:buAutoNum type="arabicPeriod"/></a:pPr>') for i in range(3))
    add_xml(s, sp("Numbered", 7 * IN, IN, 5 * IN, 3 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    # 2 numbering schemes and start
    s = blank(prs)
    for i, scheme in enumerate(["alphaLcParenR", "romanUcPeriod", "alphaUcPeriod", "arabicParenR"]):
        start = ' startAt="3"' if i == 3 else ""
        ps = "".join(para(run(f"{scheme} {k}"), f'<a:pPr marL="457200" indent="-457200"><a:buAutoNum type="{scheme}"{start}/></a:pPr>') for k in range(2))
        add_xml(s, sp(f"Num {scheme}", IN + i * 3 * IN, IN, 3 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    # 3 levels with different chars, bullet colour/size
    s = blank(prs)
    ps = (para(run("level 0"), '<a:pPr marL="285750" indent="-285750"><a:buClr><a:srgbClr val="FF0000"/></a:buClr><a:buSzPct val="150000"/><a:buFont typeface="Wingdings"/><a:buChar char="§"/></a:pPr>')
          + para(run("level 1"), '<a:pPr lvl="1" marL="742950" indent="-285750"><a:buFont typeface="Courier New"/><a:buChar char="o"/></a:pPr>')
          + para(run("level 2"), '<a:pPr lvl="2" marL="1200150" indent="-285750"><a:buChar char="–"/></a:pPr>')
          + para(run("level 0 again"), '<a:pPr marL="285750" indent="-285750"><a:buFont typeface="Wingdings"/><a:buChar char="§"/></a:pPr>'))
    add_xml(s, sp("Levels", IN, IN, 8 * IN, 4 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    # 4 mixed: bullet + plain paragraphs, buNone
    s = blank(prs)
    ps = (para(run("Heading no bullet"), '<a:pPr><a:buNone/></a:pPr>')
          + para(run("bulleted a"), '<a:pPr marL="285750" indent="-285750"><a:buChar char="•"/></a:pPr>')
          + para(run("bulleted b with "), '<a:pPr marL="285750" indent="-285750"><a:buChar char="•"/></a:pPr>').replace("</a:p>", run("two runs", 'b="1"') + "</a:p>"))
    add_xml(s, sp("Mixed", IN, IN, 8 * IN, 3 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    # 5 body placeholder bullets from master
    s = prs.slides.add_slide(prs.slide_layouts[1])
    s.shapes.title.text = "Placeholder bullets"
    body = s.placeholders[1].text_frame
    body.text = "First"
    for t, lvl in [("Second", 0), ("Nested", 1), ("Deeper", 2), ("Back", 0)]:
        p = body.add_paragraph()
        p.text = t
        p.level = lvl
    # 6 single bullet in body placeholder; bullet with gap from buFont size; picture bullet
    s = prs.slides.add_slide(prs.slide_layouts[1])
    s.shapes.title.text = "One"
    s.placeholders[1].text_frame.text = "Only item"
    prs.save(out / "bullets.pptx")


def deck_shapes(out):
    prs = new_deck()
    # 1 preset shapes with fills and lines
    s = blank(prs)
    presets = ["rect", "roundRect", "ellipse", "triangle", "rightArrow", "star5", "hexagon", "diamond",
               "chevron", "pentagon", "parallelogram", "trapezoid", "cloud", "heart", "donut", "plus"]
    for i, g in enumerate(presets):
        x, y = IN // 2 + (i % 6) * 2 * IN, IN // 2 + (i // 6) * 2 * IN
        add_xml(s, sp(f"Shape {g}", x, y, int(1.5 * IN), int(1.2 * IN), geom=g,
                      sppr_extra=SOLID(f"{(i * 37) % 256:02X}{(i * 91) % 256:02X}C0") + LN(19050, "222222")))
    # 2 fills: none, gradient linear/radial/path, pattern, alpha, theme; line dashes, widths, arrow ends
    s = blank(prs)
    fills = [
        ("NoFill", "<a:noFill/>" + LN(25400, "FF0000")),
        ("GradLin", '<a:gradFill rotWithShape="1"><a:gsLst><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs><a:gs pos="50000"><a:srgbClr val="00FF00"><a:alpha val="40000"/></a:srgbClr></a:gs><a:gs pos="100000"><a:srgbClr val="0000FF"/></a:gs></a:gsLst><a:lin ang="2700000" scaled="1"/></a:gradFill>'),
        ("GradRad", '<a:gradFill><a:gsLst><a:gs pos="0"><a:schemeClr val="accent1"/></a:gs><a:gs pos="100000"><a:schemeClr val="accent2"/></a:gs></a:gsLst><a:path path="circle"><a:fillToRect l="50000" t="50000" r="50000" b="50000"/></a:path></a:gradFill>'),
        ("GradRect", '<a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="FFFFFF"/></a:gs><a:gs pos="100000"><a:srgbClr val="000000"/></a:gs></a:gsLst><a:path path="rect"><a:fillToRect r="100000" b="100000"/></a:path></a:gradFill>'),
        ("Pattern", '<a:pattFill prst="dkDnDiag"><a:fgClr><a:srgbClr val="FF0000"/></a:fgClr><a:bgClr><a:srgbClr val="FFFFFF"/></a:bgClr></a:pattFill>'),
        ("Alpha", '<a:solidFill><a:srgbClr val="00AA00"><a:alpha val="30000"/></a:srgbClr></a:solidFill>'),
        ("Theme", '<a:solidFill><a:schemeClr val="accent5"><a:lumMod val="60000"/><a:lumOff val="40000"/></a:schemeClr></a:solidFill>'),
        ("Dash", SOLID("EEEEEE") + LN(38100, "0000FF", '<a:prstDash val="dash"/>')),
        ("SysDot", SOLID("EEEEEE") + LN(12700, "0000FF", '<a:prstDash val="sysDot"/><a:round/>')),
        ("LgDashDot", SOLID("EEEEEE") + LN(50800, "0000FF", '<a:prstDash val="lgDashDot"/>')),
        ("NoLine", SOLID("CCCCCC") + "<a:ln><a:noFill/></a:ln>"),
        ("LineAlpha", "<a:noFill/>" + '<a:ln w="63500"><a:solidFill><a:srgbClr val="000000"><a:alpha val="50000"/></a:srgbClr></a:solidFill></a:ln>'),
    ]
    for i, (name, extra) in enumerate(fills):
        x, y = IN // 2 + (i % 4) * 3 * IN, IN // 2 + (i // 4) * 2 * IN
        add_xml(s, sp(name, x, y, int(2.5 * IN), int(1.5 * IN), sppr_extra=extra))
    # 3 style-referenced fill/line (p:style), python-pptx autoshape defaults
    s = blank(prs)
    a = s.shapes.add_shape(MSO_SHAPE.ROUNDED_RECTANGLE, Inches(1), Inches(1), Inches(3), Inches(2))
    a.text = "Styled autoshape"
    b = s.shapes.add_shape(MSO_SHAPE.OVAL, Inches(5), Inches(1), Inches(2), Inches(2))
    b.fill.solid()
    b.fill.fore_color.theme_color = MSO_THEME_COLOR.ACCENT_6
    b.line.width = Pt(4)
    b.line.color.rgb = RGBColor(0x11, 0x22, 0x33)
    c = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(8), Inches(1), Inches(3), Inches(2))
    c.fill.background()
    c.text_frame.text = "Text in no-fill rect"
    c.text_frame.paragraphs[0].runs[0].font.size = Pt(18)
    # 4 shadows, effects, adjust values, rotation, flips
    s = blank(prs)
    add_xml(s, sp("Shadow", IN, IN, 2 * IN, 2 * IN, sppr_extra=SOLID("3366FF") + '<a:effectLst><a:outerShdw blurRad="50800" dist="38100" dir="2700000" algn="tl" rotWithShape="0"><a:prstClr val="black"><a:alpha val="40000"/></a:prstClr></a:outerShdw></a:effectLst>'))
    add_xml(s, sp("RoundAdj", 4 * IN, IN, 3 * IN, 2 * IN, geom="roundRect", av='<a:gd name="adj" fmla="val 50000"/>', sppr_extra=SOLID("FF9900")))
    add_xml(s, sp("Rot30", 8 * IN, IN, 2 * IN, IN, rot=1800000, sppr_extra=SOLID("00CC99")))
    add_xml(s, sp("FlipH", IN, 4 * IN, 2 * IN, IN, geom="rightArrow", flip=' flipH="1"', sppr_extra=SOLID("CC0099")))
    add_xml(s, sp("FlipV", 4 * IN, 4 * IN, 2 * IN, IN, geom="triangle", flip=' flipV="1"', sppr_extra=SOLID("9900CC")))
    add_xml(s, sp("RotFlip", 8 * IN, 4 * IN, 2 * IN, IN, geom="rightArrow", rot=-2700000 % 21600000, flip=' flipH="1" flipV="1"', sppr_extra=SOLID("0099CC")))
    add_xml(s, sp("Ellipse Rot", 10 * IN, 4 * IN, 2 * IN, IN, geom="ellipse", rot=900000, sppr_extra=SOLID("99CC00")))
    # 5 shape with text and fill (container-like), text insets, anchor
    s = blank(prs)
    add_xml(s, sp("Card", IN, IN, 4 * IN, 2 * IN, geom="roundRect", sppr_extra=SOLID("1F2937") + LN(12700, "FFFFFF"),
                  body=txbody(para(run("Card title", 'sz="2400" b="1"') , '<a:pPr algn="ctr"/>') + para(run("card body", 'sz="1400"'), '<a:pPr algn="ctr"/>'), 'anchor="ctr" lIns="182880" tIns="91440"')))
    add_xml(s, sp("Circle Label", 6 * IN, IN, 2 * IN, 2 * IN, geom="ellipse", sppr_extra=SOLID("10B981"),
                  body=txbody(para(run("42", 'sz="4000"'), '<a:pPr algn="ctr"/>'), 'anchor="ctr"')))
    add_xml(s, sp("Line Shape", IN, 4 * IN, 6 * IN, 0, geom="line", sppr_extra=LN(28575, "FF0000")))
    # 6 zero-size, off-slide, hidden shape
    s = blank(prs)
    add_xml(s, sp("Zero", IN, IN, 0, 0, sppr_extra=SOLID("FF0000")))
    add_xml(s, sp("Offslide", -2 * IN, -IN, 3 * IN, 2 * IN, sppr_extra=SOLID("00FF00")))
    el = add_xml(s, sp("Hidden", 5 * IN, 3 * IN, 2 * IN, 2 * IN, sppr_extra=SOLID("0000FF")))
    el.find(".//p:cNvPr", NS).set("hidden", "1")
    add_xml(s, sp("Descr", 8 * IN, 3 * IN, 2 * IN, 2 * IN, sppr_extra=SOLID("ABCDEF")).replace('name="Descr"', 'name="Descr" descr="alt text here" title="T"'))
    prs.save(out / "shapes.pptx")


def custgeom(paths, w=1000, h=1000):
    return f'<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/><a:pathLst>{paths}</a:pathLst></a:custGeom>'


def deck_geometry(out):
    prs = new_deck()
    s = blank(prs)
    tri = '<a:path w="1000" h="1000"><a:moveTo><a:pt x="500" y="0"/></a:moveTo><a:lnTo><a:pt x="1000" y="1000"/></a:lnTo><a:lnTo><a:pt x="0" y="1000"/></a:lnTo><a:close/></a:path>'
    add_xml(s, sp("Cust Tri", IN, IN, 2 * IN, 2 * IN, geom=custgeom(tri), sppr_extra=SOLID("FF0000")))
    curve = '<a:path w="100" h="100"><a:moveTo><a:pt x="0" y="50"/></a:moveTo><a:cubicBezTo><a:pt x="25" y="0"/><a:pt x="75" y="100"/><a:pt x="100" y="50"/></a:cubicBezTo></a:path>'
    add_xml(s, sp("Cust Curve", 4 * IN, IN, 3 * IN, IN, geom=custgeom(curve), sppr_extra="<a:noFill/>" + LN(25400, "0000FF")))
    quad = '<a:path w="100" h="100"><a:moveTo><a:pt x="0" y="100"/></a:moveTo><a:quadBezTo><a:pt x="50" y="0"/><a:pt x="100" y="100"/></a:quadBezTo><a:close/></a:path>'
    add_xml(s, sp("Cust Quad", 8 * IN, IN, 2 * IN, 2 * IN, geom=custgeom(quad), sppr_extra=SOLID("00AA00")))
    arc = '<a:path w="200" h="200"><a:moveTo><a:pt x="200" y="100"/></a:moveTo><a:arcTo wR="100" hR="100" stAng="0" swAng="10800000"/><a:close/></a:path>'
    add_xml(s, sp("Cust Arc", IN, 4 * IN, 2 * IN, 2 * IN, geom=custgeom(arc), sppr_extra=SOLID("AA00AA")))
    multi = ('<a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo><a:pt x="40" y="0"/></a:lnTo><a:lnTo><a:pt x="40" y="40"/></a:lnTo><a:close/></a:path>'
             '<a:path w="100" h="100"><a:moveTo><a:pt x="60" y="60"/></a:moveTo><a:lnTo><a:pt x="100" y="60"/></a:lnTo><a:lnTo><a:pt x="100" y="100"/></a:lnTo><a:close/></a:path>')
    add_xml(s, sp("Cust Multi", 4 * IN, 4 * IN, 2 * IN, 2 * IN, geom=custgeom(multi), sppr_extra=SOLID("123456")))
    nowh = '<a:path><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo><a:pt x="914400" y="457200"/></a:lnTo></a:path>'
    add_xml(s, sp("Cust NoWH", 8 * IN, 4 * IN, IN, IN // 2, geom=custgeom(nowh), sppr_extra="<a:noFill/>" + LN(12700, "000000")))
    open_poly = '<a:path w="300" h="100"><a:moveTo><a:pt x="0" y="100"/></a:moveTo><a:lnTo><a:pt x="100" y="0"/></a:lnTo><a:lnTo><a:pt x="200" y="100"/></a:lnTo><a:lnTo><a:pt x="300" y="0"/></a:lnTo></a:path>'
    add_xml(s, sp("Cust Polyline", 10 * IN, 4 * IN, 3 * IN, IN, geom=custgeom(open_poly), sppr_extra="<a:noFill/>" + LN(19050, "FF6600")))
    # slide 2: python-pptx freeform builder + connectors
    s = blank(prs)
    fb = s.shapes.build_freeform(Inches(1), Inches(1), scale=Inches(1))
    fb.add_line_segments([(2, 0), (2, 1), (1, 2)], close=True)
    ff = fb.convert_to_shape()
    ff.fill.solid()
    ff.fill.fore_color.rgb = RGBColor(0x33, 0x99, 0xFF)
    for i, (kind, x1, y1, x2, y2) in enumerate([(MSO_CONNECTOR.STRAIGHT, 4, 1, 8, 1), (MSO_CONNECTOR.STRAIGHT, 8, 3, 4, 2),
                                                (MSO_CONNECTOR.ELBOW, 4, 4, 8, 6), (MSO_CONNECTOR.CURVE, 9, 4, 12, 6)]):
        c = s.shapes.add_connector(kind, Inches(x1), Inches(y1), Inches(x2), Inches(y2))
        c.line.width = Pt(1 + i)
        c.line.color.rgb = RGBColor(0x11 * (i + 1), 0x22, 0x33)
    add_xml(s, ('<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="{0}" name="Arrow Connector"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr>'
                '<p:spPr><a:xfrm flipV="1"><a:off x="{1}" y="{2}"/><a:ext cx="{3}" cy="{4}"/></a:xfrm><a:prstGeom prst="straightConnector1"><a:avLst/></a:prstGeom>'
                '<a:ln w="25400"><a:solidFill><a:srgbClr val="000000"/></a:solidFill><a:headEnd type="oval"/><a:tailEnd type="triangle" w="lg" len="lg"/></a:ln></p:spPr></p:cxnSp>').format(nid(), IN, 5 * IN, 2 * IN, IN))
    add_xml(s, ('<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="{0}" name="Styled Connector"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr>'
                '<p:spPr><a:xfrm><a:off x="{1}" y="{2}"/><a:ext cx="{3}" cy="0"/></a:xfrm><a:prstGeom prst="line"><a:avLst/></a:prstGeom></p:spPr>'
                '<p:style><a:lnRef idx="2"><a:schemeClr val="accent1"/></a:lnRef><a:fillRef idx="0"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="1"><a:schemeClr val="accent1"/></a:effectRef><a:fontRef idx="minor"><a:schemeClr val="tx1"/></a:fontRef></p:style></p:cxnSp>').format(nid(), IN, 7 * IN, 4 * IN))
    prs.save(out / "geometry.pptx")


def deck_tables(out):
    prs = new_deck()
    # 1 default python-pptx table (style id)
    s = blank(prs)
    t = s.shapes.add_table(3, 3, Inches(1), Inches(1), Inches(6), Inches(2)).table
    for r in range(3):
        for c in range(3):
            t.cell(r, c).text = f"r{r}c{c}"
    # 2 merged cells, fills, alignment, fonts, empty cells
    s = blank(prs)
    gf = s.shapes.add_table(4, 3, Inches(1), Inches(1), Inches(8), Inches(3))
    t = gf.table
    t.first_row = False
    t.horz_banding = False
    t.cell(0, 0).merge(t.cell(0, 2))
    t.cell(0, 0).text = "Merged header"
    t.cell(1, 0).merge(t.cell(2, 0))
    t.cell(1, 0).text = "Tall"
    t.cell(1, 1).text = "Right"
    t.cell(1, 1).text_frame.paragraphs[0].alignment = PP_ALIGN.RIGHT
    t.cell(1, 2).fill.solid()
    t.cell(1, 2).fill.fore_color.rgb = RGBColor(0xFF, 0xEE, 0x00)
    t.cell(1, 2).text = "Yellow"
    r = t.cell(2, 1).text_frame.paragraphs[0].add_run()
    r.text = "Bold red"
    r.font.bold = True
    r.font.color.rgb = RGBColor(0xFF, 0, 0)
    r.font.size = Pt(20)
    t.cell(3, 0).text = "Two\nlines"
    t.cell(3, 1).text = ""
    t.columns[0].width = Inches(2)
    t.rows[0].height = Inches(1)
    # 3 raw table with borders, tcPr, no style
    s = blank(prs)
    cell = lambda txt, extra="": (f'<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="1200"/><a:t>{txt}</a:t></a:r></a:p></a:txBody>'
                                  f'<a:tcPr marL="45720" anchor="ctr">{extra}</a:tcPr></a:tc>')
    bord = '<a:lnL w="12700"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:lnL><a:lnR w="25400"><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill></a:lnR><a:lnT w="38100"><a:solidFill><a:srgbClr val="0000FF"/></a:solidFill></a:lnT><a:lnB w="12700"><a:noFill/></a:lnB>'
    rows = "".join(f'<a:tr h="457200">{cell(f"x{r}", bord + SOLID("EEEEEE"))}{cell(f"y{r}")}</a:tr>' for r in range(2))
    add_xml(s, (f'<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{nid()}" name="Raw Table"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr>'
                f'<p:xfrm><a:off x="{IN}" y="{IN}"/><a:ext cx="{4 * IN}" cy="{IN}"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">'
                f'<a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="{2 * IN}"/><a:gridCol w="{2 * IN}"/></a:tblGrid>{rows}</a:tbl></a:graphicData></a:graphic></p:graphicFrame>'))
    # 4 big table
    s = blank(prs)
    t = s.shapes.add_table(6, 5, Inches(0.5), Inches(0.5), Inches(12), Inches(5)).table
    for r in range(6):
        for c in range(5):
            t.cell(r, c).text = "Header" if r == 0 else f"{r * c}"
    prs.save(out / "tables.pptx")


def deck_groups(out):
    prs = new_deck()
    s = blank(prs)
    g = s.shapes.add_group_shape()
    a = g.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(1), Inches(1), Inches(2), Inches(1))
    a.fill.solid()
    a.fill.fore_color.rgb = RGBColor(0xFF, 0, 0)
    b = g.shapes.add_textbox(Inches(1), Inches(2.2), Inches(3), Inches(1))
    b.text_frame.text = "Grouped text"
    # nested group
    g2 = g.shapes.add_group_shape()
    c = g2.shapes.add_shape(MSO_SHAPE.OVAL, Inches(4), Inches(1), Inches(1), Inches(1))
    c.fill.solid()
    c.fill.fore_color.rgb = RGBColor(0, 0, 0xFF)
    # 2 scaled group (chExt != ext), rotated group, flipped group
    s = blank(prs)
    inner = sp("Scaled Child", 0, 0, 1000, 1000, sppr_extra=SOLID("00AAFF")) + sp("Scaled Child 2", 1000, 1000, 1000, 1000, geom="ellipse", sppr_extra=SOLID("FFAA00"),
                                                                                    body=txbody(para(run("in group", 'sz="1800"'))))
    add_xml(s, (f'<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{nid()}" name="Scaled Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
                f'<p:grpSpPr><a:xfrm><a:off x="{IN}" y="{IN}"/><a:ext cx="{4 * IN}" cy="{2 * IN}"/><a:chOff x="0" y="0"/><a:chExt cx="2000" cy="2000"/></a:xfrm></p:grpSpPr>{inner}</p:grpSp>'))
    inner = sp("Rot Child", 6 * IN, IN, 2 * IN, IN, sppr_extra=SOLID("AA00FF"), rot=1800000) + sp("Rot Child 2", 8 * IN, 2 * IN, IN, IN, sppr_extra=SOLID("00FFAA"))
    add_xml(s, (f'<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{nid()}" name="Rotated Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
                f'<p:grpSpPr><a:xfrm rot="5400000"><a:off x="{6 * IN}" y="{IN}"/><a:ext cx="{3 * IN}" cy="{2 * IN}"/><a:chOff x="{6 * IN}" y="{IN}"/><a:chExt cx="{3 * IN}" cy="{2 * IN}"/></a:xfrm></p:grpSpPr>{inner}</p:grpSp>'))
    inner = sp("Flip Child", 0, 0, IN, IN, geom="rightArrow", sppr_extra=SOLID("336699"))
    add_xml(s, (f'<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{nid()}" name="Flipped Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
                f'<p:grpSpPr><a:xfrm flipH="1"><a:off x="{IN}" y="{4 * IN}"/><a:ext cx="{2 * IN}" cy="{IN}"/><a:chOff x="0" y="0"/><a:chExt cx="{IN}" cy="{IN}"/></a:xfrm>{SOLID("FF0000")}</p:grpSpPr>{inner}</p:grpSp>'))
    # group with grpFill child
    inner = sp("GrpFill Child", 0, 0, IN, IN, sppr_extra="<a:grpFill/>")
    add_xml(s, (f'<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{nid()}" name="Fill Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
                f'<p:grpSpPr><a:xfrm><a:off x="{5 * IN}" y="{4 * IN}"/><a:ext cx="{IN}" cy="{IN}"/><a:chOff x="0" y="0"/><a:chExt cx="{IN}" cy="{IN}"/></a:xfrm>{SOLID("00FF00")}</p:grpSpPr>{inner}</p:grpSp>'))
    prs.save(out / "groups.pptx")


def deck_pictures(out, media):
    prs = new_deck()
    png, jpg, rgba = media / "img.png", media / "img.jpg", media / "alpha.png"
    s = blank(prs)
    s.shapes.add_picture(str(png), Inches(1), Inches(1), Inches(3), Inches(2.25))
    s.shapes.add_picture(str(jpg), Inches(5), Inches(1), Inches(4))
    s.shapes.add_picture(str(rgba), Inches(10), Inches(1), Inches(2), Inches(1.5))
    s.shapes.add_picture(str(png), Inches(1), Inches(4), Inches(3), Inches(2.25))  # duplicate media
    # 2 crops
    s = blank(prs)
    p1 = s.shapes.add_picture(str(png), Inches(1), Inches(1), Inches(3), Inches(2))
    p1.crop_left, p1.crop_right = 0.1, 0.2
    p2 = s.shapes.add_picture(str(png), Inches(5), Inches(1), Inches(3), Inches(2))
    p2.crop_top, p2.crop_bottom = 0.25, 0.05
    p3 = s.shapes.add_picture(str(jpg), Inches(9), Inches(1), Inches(3), Inches(2))
    p3.crop_left, p3.crop_top, p3.crop_right, p3.crop_bottom = -0.1, -0.1, -0.1, -0.1
    # 3 rotation / flips / alpha / border / shape-clipped
    s = blank(prs)
    p = s.shapes.add_picture(str(png), Inches(1), Inches(1), Inches(3), Inches(2))
    p.rotation = 20
    p = s.shapes.add_picture(str(png), Inches(5), Inches(1), Inches(3), Inches(2))
    p._element.spPr.find(qn("a:xfrm")).set("flipH", "1")
    p = s.shapes.add_picture(str(png), Inches(9), Inches(1), Inches(3), Inches(2))
    p.line.width = Pt(3)
    p.line.color.rgb = RGBColor(0, 0, 0)
    p = s.shapes.add_picture(str(png), Inches(1), Inches(4), Inches(3), Inches(2))
    p.auto_shape_type = MSO_SHAPE.OVAL
    p = s.shapes.add_picture(str(png), Inches(5), Inches(4), Inches(3), Inches(2))
    blip = p._element.find(".//" + qn("a:blip"))
    blip.append(frag('<a:alphaModFix amt="50000"/>'))
    p = s.shapes.add_picture(str(png), Inches(9), Inches(4), Inches(3), Inches(2))
    p.auto_shape_type = MSO_SHAPE.ROUNDED_RECTANGLE
    # 4 picture fill in an autoshape (blipFill in sp), tile, gif, svg-with-png-fallback
    s = blank(prs)
    a = s.shapes.add_shape(MSO_SHAPE.ROUNDED_RECTANGLE, Inches(1), Inches(1), Inches(3), Inches(2))
    img_part, rid = s.part.get_or_add_image_part(str(jpg))
    a._element.spPr.remove(a._element.spPr.find(qn("a:prstGeom")).getnext()) if a._element.spPr.find(qn("a:prstGeom")).getnext() is not None else None
    a._element.spPr.append(frag(f'<a:blipFill rotWithShape="1"><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>'))
    b = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(5), Inches(1), Inches(3), Inches(2))
    b._element.spPr.append(frag(f'<a:blipFill><a:blip r:embed="{rid}"/><a:tile tx="0" ty="0" sx="50000" sy="50000" flip="none" algn="tl"/></a:blipFill>'))
    s.shapes.add_picture(str(media / "img.gif"), Inches(9), Inches(1), Inches(1), Inches(1))
    svg_part, svg_rid = s.part.get_or_add_image_part(str(png))
    pic = s.shapes.add_picture(str(png), Inches(1), Inches(4), Inches(2), Inches(1.5))
    pic.name = "Logo"
    pic._element.nvPicPr.cNvPr.set("descr", "Company logo")
    prs.save(out / "pictures.pptx")


def deck_charts(out):
    prs = new_deck()
    cd = CategoryChartData()
    cd.categories = ["Q1", "Q2", "Q3", "Q4"]
    cd.add_series("Revenue", (10.5, 22, 15, 30))
    cd.add_series("Cost", (8, 12, 11.25, 18))
    one = CategoryChartData()
    one.categories = ["A", "B", "C"]
    one.add_series("Share", (50, 30, 20))
    kinds = [XL_CHART_TYPE.COLUMN_CLUSTERED, XL_CHART_TYPE.COLUMN_STACKED, XL_CHART_TYPE.COLUMN_STACKED_100,
             XL_CHART_TYPE.BAR_CLUSTERED, XL_CHART_TYPE.BAR_STACKED, XL_CHART_TYPE.LINE, XL_CHART_TYPE.LINE_MARKERS,
             XL_CHART_TYPE.AREA, XL_CHART_TYPE.AREA_STACKED, XL_CHART_TYPE.RADAR, XL_CHART_TYPE.RADAR_FILLED,
             XL_CHART_TYPE.PIE, XL_CHART_TYPE.DOUGHNUT, XL_CHART_TYPE.PIE_EXPLODED, XL_CHART_TYPE.COLUMN_CLUSTERED]
    for i, k in enumerate(kinds):
        if i % 4 == 0:
            s = blank(prs)
        data = one if k in (XL_CHART_TYPE.PIE, XL_CHART_TYPE.DOUGHNUT, XL_CHART_TYPE.PIE_EXPLODED) else cd
        x, y = Inches(0.3 + (i % 2) * 6.5), Inches(0.3 + ((i % 4) // 2) * 3.6)
        ch = s.shapes.add_chart(k, x, y, Inches(6), Inches(3.4), data).chart
        if i == 0:
            ch.has_title = True
            ch.chart_title.text_frame.text = "Revenue vs cost"
            ch.has_legend = True
            ch.legend.position = XL_LEGEND_POSITION.RIGHT
            ch.legend.include_in_layout = False
            ch.plots[0].has_data_labels = True
            ch.plots[0].data_labels.position = XL_LABEL_POSITION.OUTSIDE_END
            ch.value_axis.has_major_gridlines = False
            ch.category_axis.has_title = True
            ch.category_axis.axis_title.text_frame.text = "Quarter"
            ch.value_axis.has_title = True
            ch.value_axis.axis_title.text_frame.text = "USD"
            ch.plots[0].series[0].format.fill.solid()
            ch.plots[0].series[0].format.fill.fore_color.rgb = RGBColor(0x12, 0x34, 0x56)
        if i == 5:
            ch.has_legend = True
            ch.legend.position = XL_LEGEND_POSITION.TOP
            ch.category_axis.visible = False
        if i == 11:
            ch.has_legend = True
            ch.legend.position = XL_LEGEND_POSITION.LEFT
            pt = ch.plots[0].series[0].points[1]
            pt.format.fill.solid()
            pt.format.fill.fore_color.rgb = RGBColor(0xAA, 0x00, 0x00)
        if i == 14:
            ch.value_axis.major_gridlines.format.line.color.rgb = RGBColor(0xDD, 0xDD, 0xDD)
            ch.value_axis.tick_labels.font.color.rgb = RGBColor(0x44, 0x44, 0x44)
            ch.has_legend = False
    s = blank(prs)
    xy = XyChartData()
    ser = xy.add_series("Points")
    for a, b in [(1, 2), (2, 4.5), (3, 3), (4, 7)]:
        ser.add_data_point(a, b)
    s.shapes.add_chart(XL_CHART_TYPE.XY_SCATTER, Inches(0.3), Inches(0.3), Inches(6), Inches(3.4), xy)
    bd = BubbleChartData()
    ser = bd.add_series("Bubbles")
    for a, b, c in [(1, 2, 5), (2, 3, 10), (3, 1, 3)]:
        ser.add_data_point(a, b, c)
    s.shapes.add_chart(XL_CHART_TYPE.BUBBLE, Inches(6.8), Inches(0.3), Inches(6), Inches(3.4), bd)
    xy2 = XyChartData()
    ser = xy2.add_series("Line pts")
    for a, b in [(0, 0), (1, 1), (2, 4)]:
        ser.add_data_point(a, b)
    s.shapes.add_chart(XL_CHART_TYPE.XY_SCATTER_LINES, Inches(0.3), Inches(3.9), Inches(6), Inches(3.4), xy2)
    many = CategoryChartData()
    many.categories = ["Jan", "Feb", "Mar"]
    for n in range(4):
        many.add_series(f"S{n}", (n, n + 1, None if n == 2 else n * 2))
    s.shapes.add_chart(XL_CHART_TYPE.LINE, Inches(6.8), Inches(3.9), Inches(6), Inches(3.4), many)
    prs.save(out / "charts.pptx")


def deck_placeholders(out):
    prs = new_deck(Inches(10), Inches(7.5))
    for idx in range(len(prs.slide_layouts)):
        layout = prs.slide_layouts[idx]
        s = prs.slides.add_slide(layout)
        for ph in s.placeholders:
            pf = ph.placeholder_format
            if pf.type is not None and ph.has_text_frame:
                ph.text_frame.text = f"{layout.name}: ph {pf.idx} {pf.type}"
    # slide with placeholder override position + run override
    s = prs.slides.add_slide(prs.slide_layouts[0])
    s.shapes.title.text = "Moved title"
    s.shapes.title.left, s.shapes.title.top = Inches(0.2), Inches(0.2)
    s.shapes.title.width, s.shapes.title.height = Inches(5), Inches(1)
    s.shapes.title.text_frame.paragraphs[0].runs[0].font.size = Pt(20)
    # empty placeholders (no text) on a slide
    prs.slides.add_slide(prs.slide_layouts[1])
    prs.save(out / "placeholders.pptx")


def deck_theme(out):
    """Custom theme colours/fonts, clrMap override, master/layout decorations and backgrounds."""
    prs = new_deck()
    master = prs.slide_masters[0]
    # master decoration shape + background
    master.shapes._spTree.append(frag(sp("Master Bar", 0, 0, int(13.333 * IN), IN // 4, sppr_extra='<a:solidFill><a:schemeClr val="accent1"/></a:solidFill>')))
    layout = prs.slide_layouts[6]
    layout.shapes._spTree.append(frag(sp("Layout Box", IN, 6 * IN, 2 * IN, IN // 2, sppr_extra='<a:solidFill><a:schemeClr val="accent2"/></a:solidFill>',
                                         body=txbody(para(run("layout text"))))))
    s = blank(prs)
    add_text(s, "Slide on decorated layout", 1, 1, 8, 1, size=28)
    # slide background solid / gradient / image / bg ref
    s = blank(prs)
    s.background.fill.solid()
    s.background.fill.fore_color.rgb = RGBColor(0x10, 0x20, 0x30)
    add_text(s, "Solid background", 1, 1, 8, 1)
    s = blank(prs)
    bg = frag('<p:bg><p:bgPr><a:gradFill><a:gsLst><a:gs pos="0"><a:schemeClr val="accent1"/></a:gs><a:gs pos="100000"><a:schemeClr val="accent6"><a:lumMod val="50000"/></a:schemeClr></a:gs></a:gsLst><a:lin ang="5400000" scaled="0"/></a:gradFill><a:effectLst/></p:bgPr></p:bg>')
    s._element.cSld.insert(0, bg)
    add_text(s, "Gradient background", 1, 1, 8, 1)
    s = blank(prs)
    img_part, rid = s.part.get_or_add_image_part(str(out / "_media" / "img.jpg"))
    bg = frag(f'<p:bg><p:bgPr><a:blipFill dpi="0" rotWithShape="1"><a:blip r:embed="{rid}"/><a:srcRect/><a:stretch><a:fillRect/></a:stretch></a:blipFill><a:effectLst/></p:bgPr></p:bg>')
    s._element.cSld.insert(0, bg)
    add_text(s, "Image background", 1, 1, 8, 1)
    s = blank(prs)
    bg = frag('<p:bg><p:bgRef idx="1001"><a:schemeClr val="bg2"/></p:bgRef></p:bg>')
    s._element.cSld.insert(0, bg)
    add_text(s, "bgRef background", 1, 1, 8, 1)
    # clrMapOvr on a slide
    s = blank(prs)
    s._element.append(frag('<p:clrMapOvr><a:overrideClrMapping bg1="dk1" tx1="lt1" bg2="dk2" tx2="lt2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/></p:clrMapOvr>'))
    add_xml(s, sp("Mapped", IN, IN, 6 * IN, IN, sppr_extra='<a:solidFill><a:schemeClr val="bg1"/></a:solidFill>', body=txbody(para(run_x("tx1 mapped", "", '<a:solidFill><a:schemeClr val="tx1"/></a:solidFill>')))))
    # master background change (theme deck), hidden slide
    s = blank(prs)
    s._element.set("show", "0")
    add_text(s, "Hidden slide", 1, 1, 8, 1)
    # patch the theme: colours + fonts
    theme_part = [p for p in master.part.package.iter_parts() if p.partname.endswith("theme1.xml")][0]
    xml = theme_part.blob.decode()
    xml = xml.replace('<a:srgbClr val="4F81BD"/>', '<a:srgbClr val="7C3AED"/>', 1)
    xml = xml.replace('<a:latin typeface="Calibri"/>', '<a:latin typeface="Lora"/>', 1)
    theme_part._blob = xml.encode()
    prs.save(out / "theme.pptx")


def deck_notes(out):
    prs = new_deck()
    for i in range(3):
        s = prs.slides.add_slide(prs.slide_layouts[5])
        s.shapes.title.text = f"Slide {i + 1}"
        if i != 1:
            s.notes_slide.notes_text_frame.text = f"Speaker note {i + 1}\nsecond line"
    prs.save(out / "notes.pptx")


def eot_wrap(ttf: bytes, family: str, style="Regular", full=None) -> bytes:
    """An uncompressed EOT (version 0x00020001) around a TrueType font."""
    def ustr(s):
        b = s.encode("utf-16-le")
        return struct.pack("<H", len(b)) + b
    full = full or f"{family} {style}"
    body = (struct.pack("<H", 0) + ustr(family) + struct.pack("<H", 0) + ustr(style) + struct.pack("<H", 0) + ustr("Version 1.0")
            + struct.pack("<H", 0) + ustr(full) + struct.pack("<H", 0) + struct.pack("<H", 0))
    panose = bytes(10)
    head = (struct.pack("<IIII", 0, len(ttf), 0x00020001, 0) + panose + struct.pack("<BB", 1, 0)
            + struct.pack("<IHH", 400, 0, 0x504C) + struct.pack("<IIII", 0, 0, 0, 0) + struct.pack("<II", 0, 0)
            + struct.pack("<I", 0) + struct.pack("<IIII", 0, 0, 0, 0))
    assert len(head) == 80
    data = head + body + ttf
    total = len(data)
    return struct.pack("<I", total) + data[4:]


def subset_font(path: Path) -> bytes:
    """A small, deterministic subset (ASCII letters) of a fixture font."""
    from fontTools import subset
    from fontTools.ttLib import TTFont
    font = TTFont(str(path))
    opts = subset.Options()
    opts.drop_tables += ["DSIG"]
    sub = subset.Subsetter(opts)
    sub.populate(text="ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz ")
    sub.subset(font)
    font["head"].modified = font["head"].created
    buf = io.BytesIO()
    font.save(buf, reorderTables=True)
    return buf.getvalue()


def deck_fonts(out):
    prs = new_deck()
    ttf = subset_font(ROOT / "parity/fixtures/ParityDisplay-Regular.ttf")
    s = blank(prs)
    add_text(s, "Embedded raw ttf", 1, 1, 8, 1, size=32, font="Parity Display")
    add_text(s, "Embedded eot", 1, 2.5, 8, 1, size=32, font="Parity EOT")
    add_text(s, "Referenced only", 1, 4, 8, 1, size=32, font="Not Embedded Sans")
    add_text(s, "Bold variant", 1, 5.5, 8, 1, size=32, font="Parity Display").text_frame.paragraphs[0].runs[0].font.bold = True
    prs.save(out / "fonts.pptx")
    # inject the embedded fonts: parts, rels, content types, embeddedFontLst
    add_embedded_fonts(out / "fonts.pptx", [
        ("Parity Display", {"regular": ttf}),
        ("Parity EOT", {"regular": eot_wrap(ttf, "Parity EOT")}),
    ])


def add_embedded_fonts(path: Path, fonts):
    src = zipfile.ZipFile(path)
    entries = {i.filename: src.read(i.filename) for i in src.infolist()}
    src.close()
    rels = entries["ppt/_rels/presentation.xml.rels"].decode()
    pres = entries["ppt/presentation.xml"].decode()
    ct = entries["[Content_Types].xml"].decode()
    if 'Extension="fntdata"' not in ct:
        ct = ct.replace("<Default ", '<Default Extension="fntdata" ContentType="application/x-fontdata"/><Default ', 1)
    lst = "<p:embeddedFontLst>"
    n = 0
    for family, faces in fonts:
        lst += f'<p:embeddedFont><p:font typeface="{family}"/>'
        for style, data in faces.items():
            n += 1
            rid = f"rIdFont{n}"
            entries[f"ppt/fonts/font{n}.fntdata"] = data
            rels = rels.replace("</Relationships>", f'<Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/font" Target="fonts/font{n}.fntdata"/></Relationships>')
            lst += f'<p:{style} r:id="{rid}"/>'
        lst += "</p:embeddedFont>"
    lst += "</p:embeddedFontLst>"
    # embeddedFontLst goes after notesSz (and before custShowLst/defaultTextStyle)
    i = pres.index("<p:defaultTextStyle")
    pres = pres[:i] + lst + pres[i:]
    entries["ppt/_rels/presentation.xml.rels"] = rels.encode()
    entries["ppt/presentation.xml"] = pres.encode()
    entries["[Content_Types].xml"] = ct.encode()
    write_zip(path, entries)


def write_zip(path: Path, entries):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name, data in entries.items():
            info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data)


def slim(path: Path):
    """Pin timestamps and drop the thumbnail to keep the corpus small and stable."""
    src = zipfile.ZipFile(path)
    entries = {}
    for i in src.infolist():
        if i.filename == "docProps/thumbnail.jpeg":
            continue
        data = src.read(i.filename)
        if i.filename == "_rels/.rels":
            data = data.replace(b'<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail" Target="docProps/thumbnail.jpeg"/>', b"")
        if i.filename == "docProps/core.xml":
            import re
            data = re.sub(rb"<dcterms:modified[^>]*>[^<]*</dcterms:modified>", b'<dcterms:modified xsi:type="dcterms:W3CDTF">2026-01-01T00:00:00Z</dcterms:modified>', data)
        entries[i.filename] = data
    src.close()
    write_zip(path, entries)


def deck_more(out):
    """Second-round probes: list geometry, numbering, levels, dashes, charts, rotations."""
    prs = new_deck()
    # 1 list marker gaps: marL vs indent, sizes
    s = blank(prs)
    for i, (marl, ind, sz) in enumerate([(457200, -228600, 1800), (228600, -457200, 2400), (685800, -342900, 1200), (0, 0, 2000)]):
        ps = "".join(para(run(f"item {k}", f'sz="{sz}"'), f'<a:pPr marL="{marl}" indent="{ind}"><a:buChar char="•"/></a:pPr>') for k in range(2))
        add_xml(s, sp(f"Gap {i}", IN // 2 + i * 3 * IN, IN, 3 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
        ps = "".join(para(run(f"num {k}", f'sz="{sz}"'), f'<a:pPr marL="{marl}" indent="{ind}"><a:buAutoNum type="arabicPeriod"/></a:pPr>') for k in range(2))
        add_xml(s, sp(f"NumGap {i}", IN // 2 + i * 3 * IN, 4 * IN, 3 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    # 2 numbering start values and literal schemes
    s = blank(prs)
    for i, (scheme, start) in enumerate([("arabicPeriod", 4), ("alphaLcPeriod", 3), ("romanLcPeriod", 4), ("alphaUcParenBoth", 27), ("arabicParenBoth", 1), ("romanUcParenR", 9)]):
        ps = "".join(para(run(f"{scheme} {k}"), f'<a:pPr marL="457200" indent="-457200"><a:buAutoNum type="{scheme}" startAt="{start}"/></a:pPr>') for k in range(3))
        add_xml(s, sp(f"Start {scheme}", IN // 2 + (i % 3) * 4 * IN, IN + (i // 3) * 3 * IN, 4 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    # 3 levels in a plain shape (otherStyle) and in a text box; rotated/flipped text; vertical text
    s = blank(prs)
    ps = para(run("lvl0 a")) + para(run("lvl1 b"), '<a:pPr lvl="1"/>') + para(run("lvl2 c"), '<a:pPr lvl="2"/>')
    add_xml(s, sp("Levels Shape", IN, IN, 4 * IN, 2 * IN, sppr_extra=SOLID("DDEEFF"), body=txbody(ps)))
    tb = sp("Levels Box", 6 * IN, IN, 4 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')).replace("<p:cNvSpPr/>", '<p:cNvSpPr txBox="1"/>')
    add_xml(s, tb)
    add_xml(s, sp("Rot Text", IN, 4 * IN, 3 * IN, IN, rot=2700000, sppr_extra="<a:noFill/>", body=txbody(para(run("rotated text", 'sz="2000"')), 'wrap="square"')))
    add_xml(s, sp("Flip Text", 5 * IN, 4 * IN, 3 * IN, IN, flip=' flipH="1"', sppr_extra="<a:noFill/>", body=txbody(para(run("flipped text", 'sz="2000"')), 'wrap="square"')))
    add_xml(s, sp("Vert Text", 9 * IN, 4 * IN, IN, 3 * IN, sppr_extra="<a:noFill/>", body=txbody(para(run("vertical", 'sz="2000"')), 'wrap="square" vert="vert270"')))
    # 4 more dashes, joins, caps, compound lines
    s = blank(prs)
    for i, d in enumerate(["solid", "sysDash", "sysDashDot", "sysDashDotDot", "dashDot", "lgDash", "lgDashDotDot", "dot"]):
        extra = f'<a:prstDash val="{d}"/>' + ("<a:miter/>" if i == 1 else "<a:bevel/>" if i == 2 else "")
        add_xml(s, sp(f"Dash {d}", IN // 2 + (i % 4) * 3 * IN, IN + (i // 4) * 3 * IN, int(2.5 * IN), 2 * IN, sppr_extra=SOLID("F5F5F5") + LN(25400, "333333", extra)))
    # 5 charts: palette beyond four, legend bottom, no legend, data label positions, gap, line with title
    s = blank(prs)
    six = CategoryChartData()
    six.categories = ["A", "B"]
    for n in range(7):
        six.add_series(f"P{n}", (n + 1, n + 2))
    ch = s.shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED, Inches(0.3), Inches(0.3), Inches(6), Inches(3.4), six).chart
    ch.has_legend = True
    ch.legend.position = XL_LEGEND_POSITION.BOTTOM
    cd = CategoryChartData()
    cd.categories = ["X", "Y", "Z"]
    cd.add_series("One", (3, 1, 2))
    ch = s.shapes.add_chart(XL_CHART_TYPE.LINE_MARKERS, Inches(6.8), Inches(0.3), Inches(6), Inches(3.4), cd).chart
    ch.has_legend = False
    ch.has_title = True
    ch.chart_title.text_frame.text = "Line title"
    ch.plots[0].has_data_labels = True
    ch.plots[0].data_labels.position = XL_LABEL_POSITION.ABOVE
    ch = s.shapes.add_chart(XL_CHART_TYPE.BAR_CLUSTERED, Inches(0.3), Inches(3.9), Inches(6), Inches(3.4), cd).chart
    ch.plots[0].has_data_labels = True
    ch.plots[0].data_labels.position = XL_LABEL_POSITION.CENTER
    ch.category_axis.has_major_gridlines = True
    ch = s.shapes.add_chart(XL_CHART_TYPE.PIE, Inches(6.8), Inches(3.9), Inches(6), Inches(3.4), cd).chart
    ch.has_legend = True
    ch.legend.position = XL_LEGEND_POSITION.CORNER
    ch.plots[0].has_data_labels = True
    ch.plots[0].data_labels.position = XL_LABEL_POSITION.INSIDE_END
    # 6 table with styled header and theme fills, plus text with spacing/line height
    s = blank(prs)
    t = s.shapes.add_table(3, 2, Inches(1), Inches(1), Inches(6), Inches(2)).table
    for r in range(3):
        for c in range(2):
            t.cell(r, c).text = f"r{r}c{c}"
    t.cell(0, 0).fill.solid()
    t.cell(0, 0).fill.fore_color.theme_color = MSO_THEME_COLOR.ACCENT_2
    t.cell(1, 1).text_frame.paragraphs[0].runs[0].font.italic = True
    t.cell(1, 1).text_frame.paragraphs[0].runs[0].font.name = "Georgia"
    t.cell(2, 0).text_frame.paragraphs[0].alignment = PP_ALIGN.CENTER
    t.cell(2, 1).text_frame.text = ""
    ps = (para(run("Spaced", 'sz="2000" spc="300"'), '<a:pPr><a:lnSpc><a:spcPct val="150000"/></a:lnSpc></a:pPr>')
          + para(run("Points", 'sz="2000"'), '<a:pPr><a:lnSpc><a:spcPts val="3000"/></a:lnSpc></a:pPr>'))
    add_xml(s, sp("Spacing", 8 * IN, IN, 4 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(ps, 'wrap="square"')))
    prs.save(out / "more.pptx")


def deck_spacing(out):
    """Paragraph spacing: flex columns, list gaps, anchors, empty/bulleted paragraphs, line breaks."""
    prs = new_deck()
    rpr = '<a:rPr lang="en-US" sz="1800"/>'

    def p(t, spc="", attrs=""):
        return f'<a:p><a:pPr{attrs}>{spc}</a:pPr><a:r>{rpr}<a:t>{t}</a:t></a:r></a:p>'

    aft = lambda v: f'<a:spcAft><a:spcPts val="{v}"/></a:spcAft>'  # noqa: E731
    bef = lambda v: f'<a:spcBef><a:spcPts val="{v}"/></a:spcBef>'  # noqa: E731
    bu, chr_ = ' marL="285750" indent="-285750"', '<a:buChar char="•"/>'
    num = '<a:buAutoNum type="arabicPeriod"/>'
    cases = [
        ("A", 't', p("a1", aft(900)) + p("a2")),
        ("B", 't', p("b1") + p("b2", bef(600))),
        ("C", 't', p("c1", aft(900)) + p("c2", aft(900)) + p("c3", aft(900))),
        ("D", 't', p("d1", aft(600)) + p("d2", aft(1200)) + p("d3")),
        ("E", 't', p("e1", aft(900))),
        ("F", 't', p("f1", '<a:spcAft><a:spcPct val="50000"/></a:spcAft>') + p("f2")),
        ("G", 't', p("g1", bef(300) + aft(600)) + p("g2", bef(300))),
        ("H", 't', p("h1", aft(900) + chr_, bu) + p("h2", chr_, bu)),
        ("I", 't', p("i1", aft(900)) + "<a:p><a:pPr/></a:p>" + p("i3")),
        ("J", 't', p("j1", aft(900) + '<a:lnSpc><a:spcPct val="150000"/></a:lnSpc>', ' algn="ctr"')
         + p("j2").replace("<a:r>", '<a:r><a:rPr lang="en-US" sz="2400" b="1"/><a:t>BIG</a:t></a:r><a:r>', 1)),
        ("K", 't', p("k1", aft(900) + bef(900)) + p("k2", aft(900) + bef(900))),
        ("Ctr", 'ctr', p("x1", aft(900)) + p("x2")),
        ("Bottom", 'b', p("o1", aft(900)) + p("o2")),
        ("NoAnchor", None, p("n1", aft(900)) + p("n2")),
        ("NumList", 't', p("r1", aft(900) + num, bu) + p("r2", num, bu)),
        ("ListUneq", None, p("l1", aft(600) + chr_, bu) + p("l2", aft(1200) + chr_, bu) + p("l3", chr_, bu)),
        ("ListCtr", 'ctr', p("lc1", chr_, bu) + p("lc2", chr_, bu)),
        ("FlexEmpty", None, p("f1", aft(900)) + f"<a:p><a:pPr>{aft(900)}</a:pPr><a:endParaRPr lang=\"en-US\"/></a:p>" + p("f3", aft(900))),
        ("MixedBullets", None, p("m1", aft(900) + chr_, bu) + p("m2", aft(900))),
        ("Styled", 't', p("s1", aft(900)).replace(rpr, '<a:rPr lang="en-US" sz="1800" b="1"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:rPr>')
         + f'<a:p><a:pPr algn="r"/><a:r>{rpr}<a:t>s2 </a:t></a:r><a:r><a:rPr lang="en-US" sz="1800" i="1"/><a:t>italic</a:t></a:r><a:br>{rpr}</a:br><a:r>{rpr}<a:t>after br</a:t></a:r></a:p>'),
    ]
    for i, (name, anchor, ps) in enumerate(cases):
        if i % 12 == 0:
            s = blank(prs)
        k = i % 12
        bp = f'wrap="square" anchor="{anchor}"' if anchor else 'wrap="square"'
        add_xml(s, sp(name, IN // 2 + (k % 4) * 3 * IN, IN // 2 + (k // 4) * 2 * IN, int(2.5 * IN), int(1.5 * IN), sppr_extra="<a:noFill/>", body=txbody(ps, bp)))
    # inherited spacing (lstStyle), insets, rotation; a styled line break
    s = blank(prs)
    add_xml(s, sp("Inherit", IN, IN, 3 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(p("i1") + p("i2"), "", f"<a:lvl1pPr>{aft(900)}</a:lvl1pPr>")))
    add_xml(s, sp("Insets", 5 * IN, IN, 3 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(p("p1", aft(900)) + p("p2"), 'anchor="t" lIns="91440" tIns="45720"')))
    add_xml(s, sp("Rotated", 9 * IN, IN, 3 * IN, 2 * IN, rot=1800000, sppr_extra="<a:noFill/>", body=txbody(p("q1", aft(900)) + p("q2"), 'anchor="t"')))
    br = '<a:br><a:rPr lang="en-US" sz="2000" b="1" i="1" u="sng" spc="100"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill><a:latin typeface="Georgia"/></a:rPr></a:br>'
    add_xml(s, sp("Break", IN, 4 * IN, 4 * IN, 2 * IN, sppr_extra="<a:noFill/>", body=txbody(f'<a:p><a:pPr/><a:r><a:rPr lang="en-US"/><a:t>one</a:t></a:r>{br}<a:r><a:rPr lang="en-US"/><a:t>two</a:t></a:r></a:p>')))
    prs.save(out / "spacing.pptx")


def deck_media(out):
    """Picture file types: which extensions are kept, `jpeg` -> `jpg`, the rest named `.png`; svgBlip ignored."""
    def img(fmt, w, color):
        b = io.BytesIO()
        Image.new("RGB", (w, 10), color).save(b, fmt)
        return b.getvalue()

    exts = ["jpeg", "PNG", "bmp", "tiff", "emf", "wmf", "tif", "webp", "svg", "xyz", "JPG", "gif", ""]
    prs = new_deck()
    s = blank(prs)
    for i in range(len(exts) + 1):
        p = s.shapes.add_picture(io.BytesIO(img("PNG", 20 + i, (i * 15, 10, 10))), Inches(0.2 + (i % 7) * 1.8), Inches(1 + (i // 7) * 2), Inches(1.5), Inches(1))
        p.name = f"Pic {i}"
    path = out / "media.pptx"
    prs.save(path)
    z = zipfile.ZipFile(path)
    e = {i.filename: z.read(i.filename) for i in z.infolist()}
    z.close()
    media = sorted((k for k in e if k.startswith("ppt/media/")), key=lambda k: int(k.split("image")[1].split(".")[0]))
    rels = e["ppt/slides/_rels/slide1.xml.rels"].decode()
    content = {"jpeg": img("JPEG", 20, (200, 10, 10)), "bmp": img("BMP", 21, (10, 200, 10)), "tiff": img("TIFF", 22, (10, 10, 200)),
               "emf": b"\x01\x00\x00\x00fake-emf", "wmf": b"\xd7\xcd\xc6\x9afake-wmf", "webp": img("WEBP", 23, (1, 2, 3)),
               "svg": b'<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="red"/></svg>',
               "gif": img("GIF", 24, (9, 9, 9))}
    for m, x in zip(media, exts):
        target = m.rsplit(".", 1)[0] + ("." + x if x else "")
        data = e.pop(m)
        e[target] = content.get(x.lower(), data)
        rels = rels.replace("../media/" + m.split("/")[-1] + '"', "../media/" + target.split("/")[-1] + '"')
    svg = "ppt/media/vector.svg"
    e[svg] = content["svg"]
    rels = rels.replace("</Relationships>", '<Relationship Id="rId99" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/vector.svg"/></Relationships>')
    sl = e["ppt/slides/slide1.xml"].decode()
    last = media[-1]
    rid = [r for r in rels.split("<Relationship ") if last.split("/")[-1] + '"' in r][0].split('Id="')[1].split('"')[0]
    sl = sl.replace(f'<a:blip r:embed="{rid}"/>', f'<a:blip r:embed="{rid}"><a:extLst><a:ext uri="{{96DAC541-7B7A-43D3-8B79-37D633B846F1}}"><asvg:svgBlip xmlns:asvg="http://schemas.microsoft.com/office/drawing/2016/SVG/main" r:embed="rId99"/></a:ext></a:extLst></a:blip>')
    e["ppt/slides/slide1.xml"] = sl.encode()
    e["ppt/slides/_rels/slide1.xml.rels"] = rels.encode()
    ct = e["[Content_Types].xml"].decode()
    defaults = "".join(f'<Default Extension="{x}" ContentType="application/octet-stream"/>' for x in ["jpeg", "bmp", "tiff", "emf", "wmf", "tif", "webp", "svg", "xyz", "JPG", "gif"] if f'Extension="{x}"' not in ct)
    e["[Content_Types].xml"] = ct.replace("</Types>", defaults + "</Types>").encode()
    write_zip(path, e)


def deck_scaled(out):
    """A 4:3 deck (scale 4/3) with SVG shapes, pictures, a table, a chart and a group."""
    prs = new_deck(Inches(10), Inches(7.5))
    s = blank(prs)
    add_xml(s, sp("Grad", IN // 3, IN // 3, int(2.2 * IN), int(1.3 * IN), sppr_extra='<a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs><a:gs pos="100000"><a:srgbClr val="0000FF"/></a:gs></a:gsLst><a:lin ang="5400000"/></a:gradFill>' + LN(28575, "000000")))
    add_xml(s, sp("Star", 3 * IN, IN // 3, int(1.7 * IN), int(1.3 * IN), geom="star16", sppr_extra=SOLID("FFCC00") + LN(9525, "333333")))
    add_xml(s, sp("Oval", 5 * IN, IN // 3, int(1.7 * IN), int(1.1 * IN), geom="ellipse", sppr_extra=SOLID("00CCFF") + LN(19050, "003344", '<a:prstDash val="dash"/>')))
    add_xml(s, sp("Shadowed", 7 * IN, IN // 3, int(1.7 * IN), int(1.1 * IN), sppr_extra=SOLID("3366FF") + '<a:effectLst><a:outerShdw blurRad="63500" dist="25400" dir="5400000"><a:srgbClr val="000000"><a:alpha val="50000"/></a:srgbClr></a:outerShdw></a:effectLst>'))
    add_xml(s, sp("Round", IN // 3, 2 * IN, int(2.3 * IN), int(1.3 * IN), geom="roundRect", sppr_extra=SOLID("AA3366"),
                  body=txbody(para(run("Rounded text", 'sz="1700" spc="150"'), '<a:pPr algn="r"/>'), 'anchor="b" lIns="45720" tIns="45720" rIns="45720" bIns="45720"')))
    buf = io.BytesIO(png_bytes(50, 30, "RGB", 9))
    pic = s.shapes.add_picture(buf, Inches(3), Inches(2), Inches(1.7), Inches(1.1))
    pic.crop_left = 0.1
    pic.crop_bottom = 0.2
    t = s.shapes.add_table(2, 3, Inches(5), Inches(2), Inches(4.3), Inches(1.1)).table
    for r in range(2):
        for c in range(3):
            t.cell(r, c).text = f"{r}{c}"
    cd = CategoryChartData()
    cd.categories = ["a", "b"]
    cd.add_series("s", (1, 2))
    s.shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED, Inches(0.3), Inches(3.8), Inches(4.3), Inches(3.3), cd)
    g = s.shapes.add_group_shape()
    a = g.shapes.add_shape(MSO_SHAPE.OVAL, Inches(5.1), Inches(4), Inches(1.3), Inches(1.3))
    a.fill.solid()
    a.fill.fore_color.rgb = RGBColor(0x22, 0x88, 0x44)
    b = g.shapes.add_shape(MSO_SHAPE.CHEVRON, Inches(6.7), Inches(4.3), Inches(1.7), Inches(0.9))
    b.fill.solid()
    b.fill.fore_color.rgb = RGBColor(0x88, 0x22, 0x44)
    c = s.shapes.add_connector(MSO_CONNECTOR.ELBOW, Inches(5), Inches(6), Inches(9), Inches(7))
    c.line.width = Pt(1.5)
    add_text(s, "Scaled caption", 5, 5.4, 4, 0.5, size=13)
    prs.save(out / "scaled.pptx")


def deck_sizes(out):
    for name, (w, h) in {"size-4x3": (Inches(10), Inches(7.5)), "size-custom": (Emu(9144000), Emu(5143500))}.items():
        prs = new_deck(w, h)
        s = blank(prs)
        add_text(s, f"{name} text", 0.5, 0.5, 5, 1, size=24)
        a = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(1), Inches(2), Inches(3), Inches(1))
        a.fill.solid()
        a.fill.fore_color.rgb = RGBColor(0xEE, 0x55, 0x22)
        prs.save(out / f"{name}.pptx")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=str(ROOT / "crates/presenton-pptx/tests/reader/corpus"))
    ap.add_argument("--only", default="")
    args = ap.parse_args()
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    media = out / "_media"
    media.mkdir(exist_ok=True)
    (media / "img.png").write_bytes(png_bytes())
    (media / "alpha.png").write_bytes(png_bytes(32, 32, "RGBA", 5))
    (media / "img.jpg").write_bytes(jpeg_bytes())
    (media / "img.gif").write_bytes(gif_bytes())
    decks = {
        "text": deck_text, "bullets": deck_bullets, "shapes": deck_shapes, "geometry": deck_geometry,
        "tables": deck_tables, "groups": deck_groups, "pictures": lambda o: deck_pictures(o, media),
        "charts": deck_charts, "placeholders": deck_placeholders, "theme": deck_theme, "notes": deck_notes,
        "fonts": deck_fonts, "sizes": deck_sizes, "more": deck_more, "scaled": deck_scaled, "spacing": deck_spacing, "media": deck_media,
    }
    only = set(filter(None, args.only.split(",")))
    for name, fn in decks.items():
        if only and name not in only:
            continue
        fn(out)
    for p in out.glob("*.pptx"):
        if not only or any(p.stem.startswith(o) for o in only):
            slim(p)
    for f in media.iterdir():
        f.unlink()
    media.rmdir()
    print("ok")


if __name__ == "__main__":
    main()
