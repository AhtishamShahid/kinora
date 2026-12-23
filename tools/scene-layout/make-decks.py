#!/usr/bin/env python3
"""Presentation JSON corpus for the presenton_scene::layout oracle.

Writes one ``PresentationWithSlides``-shaped JSON per deck into <out>:

* ``tpl-<template>.json``: every golden layout of a template (``ui`` exactly as
  crates/presenton-scene/tests/fixtures/template-inputs.json.gz holds it), with the
  template's fonts and theme (as tools/scene/seed-decks.py seeds them).
* ``gen-*.json``: generated content (``--generated``): text-length sweeps over every
  template font, autofit edge cases, alignment/spacing variants, RTL and CJK text.

Usage: make-decks.py <template-inputs.json.gz> <upstream templates dir> <out dir> [--generated]
"""
import gzip
import json
import sys
from pathlib import Path

WORDS = ("Growth strategy delivers measurable outcomes across every regional market while "
         "teams align on priorities, budgets and timelines for the coming fiscal year").split()
RTL = "تحقق الاستراتيجية نتائج ملموسة في كل الأسواق الإقليمية بينما تتوافق الفرق على الأولويات"
HEBREW = "האסטרטגיה מספקת תוצאות מדידות בכל השווקים האזוריים"
CJK = "我们的增长战略在每个区域市场都取得了可衡量的成果，团队在优先事项、预算和时间表上保持一致。"
JA = "成長戦略はすべての地域市場で測定可能な成果をもたらします。"


def deck(name, fonts, theme, slides):
    return {
        "id": name, "version": "v2-standard", "title": name, "fonts": fonts, "theme": theme,
        "slides": [{"id": f"{name}-{i}", "index": i, "layout": s.get("layout", f"l{i}"),
                    "layout_group": s.get("group", name), "ui": s["ui"],
                    "speaker_note": s.get("note", f"Notes {i}")} for i, s in enumerate(slides)],
    }


def text_el(x, y, w, h, text, font, align="left", rotation=0.0, valign="top"):
    """A Template V2 text element (the shape the golden layouts use)."""
    f = {"size": font.get("size", 24), "family": font["family"], "color": font.get("color", "#111111"),
         "bold": font.get("weight", 400) >= 700, "line_height": font.get("lineHeight", 1.2),
         "letter_spacing": font.get("letterSpacing", 0)}
    return {"type": "text", "position": {"x": x, "y": y}, "size": {"width": w, "height": h}, "rotation": rotation,
            "font": f, "alignment": {"horizontal": align, "vertical": valign},
            "runs": [{"text": text, "font": f}], "decorative": False}


def words(n):
    return " ".join(WORDS[i % len(WORDS)] for i in range(n))


def generated(corpus):
    out = {}
    # Text-length sweeps: every template font family, at several sizes and widths.
    for t in corpus:
        families = list(t["fonts"].keys()) if isinstance(t["fonts"], dict) else []
        slides = []
        for fi, family in enumerate(families):
            els = []
            for k, (n, size, width) in enumerate([(1, 40, 600), (3, 28, 300), (8, 22, 360), (20, 18, 520),
                                                    (40, 14, 560), (2, 64, 900)]):
                els.append(text_el(40 + (k % 2) * 620, 30 + (k // 2) * 230, width, 200, words(n),
                                   {"family": family, "size": size, "color": "#1f2937",
                                    "weight": 700 if k == 5 else 400}))
            slides.append({"ui": {"background": "#ffffff", "elements": els}, "layout": f"sweep-{fi}"})
        if slides:
            out[f"gen-sweep-{t['template']}"] = deck(f"gen-sweep-{t['template']}", t["fonts"], None, slides)
    first = corpus[0]
    fam = next(iter(first["fonts"].keys()))
    font = {"family": fam, "size": 32, "color": "#111111"}
    # Autofit edge cases: overflowing boxes, long words, single-line overflow, trailing newlines.
    fit = []
    for k, (text, w, h, size) in enumerate([
        (words(60), 400, 120, 32), (words(12), 300, 60, 40), ("Supercalifragilisticexpialidocious" * 2, 300, 80, 36),
        ("Line one\nLine two\n", 500, 90, 30), ("Trailing space   ", 500, 50, 30), ("\n\nLeading newlines", 500, 140, 28),
        (words(200), 1200, 200, 24), ("A", 20, 10, 48),
    ]):
        fit.append({"ui": {"background": "#ffffff", "elements": [
            text_el(40, 40, w, h, text, dict(font, size=size), align=["left", "center", "right", "justify"][k % 4])]},
            "layout": f"fit-{k}"})
    out["gen-autofit"] = deck("gen-autofit", first["fonts"], None, fit)
    # Alignment, letter/line spacing, rotation.
    var = []
    for k, align in enumerate(["left", "center", "right", "justify"]):
        els = [text_el(40, 40 + 160 * j, 560, 140, words(14 + 3 * j),
                       dict(font, size=20 + 4 * j, letterSpacing=[0, 1.5, -0.5, 3][j], lineHeight=[1, 1.2, 1.5, 0.9][j]),
                       align=align) for j in range(4)]
        els.append(text_el(700, 200, 400, 120, words(10), dict(font, size=26), rotation=[0, 15, -30, 90][k]))
        var.append({"ui": {"background": "#ffffff", "elements": els}, "layout": f"var-{k}"})
    out["gen-variants"] = deck("gen-variants", first["fonts"], None, var)
    # RTL / CJK (fallback fonts).
    intl = []
    for k, text in enumerate([RTL, HEBREW, CJK, JA, RTL + " " + words(5), CJK * 3]):
        intl.append({"ui": {"background": "#ffffff", "elements": [
            text_el(60, 60, 700, 300, text, dict(font, size=30)),
            text_el(60, 400, 1100, 200, text, {"family": "Albert Sans", "size": 24, "color": "#222222"}, align="right"),
        ]}, "layout": f"intl-{k}"})
    out["gen-intl"] = deck("gen-intl", first["fonts"], None, intl)
    return out


def main():
    inputs, templates, out_dir = sys.argv[1:4]
    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    corpus = json.loads(gzip.open(inputs).read())
    for t in corpus:
        theme = json.loads((Path(templates) / t["template"] / "template.json").read_text()).get("theme")
        slides = [{"group": t["template"], "layout": layout.get("id") or f"layout-{i}", "ui": layout,
                   "note": f"Notes for {t['template']} {i} & <more>"} for i, layout in enumerate(t["layouts"])]
        (out / f"tpl-{t['template']}.json").write_text(json.dumps(deck(f"tpl-{t['template']}", t["fonts"], theme, slides)))
    if "--generated" in sys.argv:
        for name, d in generated(corpus).items():
            (out / f"{name}.json").write_text(json.dumps(d))


if __name__ == "__main__":
    main()
