#!/usr/bin/env python3
"""E3 input for docs/export-design.md: turn the measure-layout.mjs dump into text cases.

Keeps text boxes with one custom platform font, a uniform style and no autofit shrink,
maps Chromium's platform font (PostScript name) to its file with fontTools.

Usage: <venv>/bin/python extract-text-cases.py <upstream> <layout-dump-dir> <out.json>
"""
import collections
import glob
import json
import sys

from fontTools.ttLib import TTFont

upstream, dump_dir, out = sys.argv[1:4]
files = glob.glob(f"{upstream}/templates/*/static/*.[ot]tf") + glob.glob(
    f"{upstream}/servers/nextjs/public/vendor/fonts/**/*.[ot]tf", recursive=True)
index = {}
for f in files:
    try:
        font = TTFont(f, lazy=True)
        names = font["name"]
        variable = "fvar" in font
        index.setdefault(names.getDebugName(6), (f, variable))
        if variable:
            for inst in font["fvar"].instances:
                if inst.postscriptNameID != 0xFFFF:
                    index.setdefault(names.getDebugName(inst.postscriptNameID), (f, variable))
    except Exception:  # noqa: BLE001 - unreadable fonts are skipped
        pass

cases, skipped = [], collections.Counter()
for path in glob.glob(f"{dump_dir}/*.json"):
    if path.endswith("summary.json"):
        continue
    rec = json.load(open(path))
    for t in rec["texts"]:
        pf = t.get("platformFonts") or []
        if not t["text"].strip():
            skipped["empty"] += 1
            continue
        if t["fitScale"]:
            skipped["shrunk"] += 1
            continue
        if len(pf) != 1 or not pf[0]["isCustomFont"]:
            skipped["fonts"] += 1
            continue
        styles = t["styles"][1:] or t["styles"]
        keys = {(s["fontFamily"], s["fontSize"], s["fontWeight"], s["fontStyle"], s["letterSpacing"],
                 s["lineHeight"], s["textTransform"]) for s in styles}
        if len(keys) != 1:
            skipped["mixed"] += 1
            continue
        s = styles[0]
        if s["textTransform"] != "none" or not s["lineHeight"].endswith("px"):
            skipped["other"] += 1
            continue
        if pf[0]["postScriptName"] not in index:
            skipped["nofile"] += 1
            continue
        font_file, variable = index[pf[0]["postScriptName"]]
        cases.append(dict(
            id=f"{rec['file']}#{t['i']}", text=t["text"], font=font_file, variable=variable,
            weight=float(s["fontWeight"]), italic=s["fontStyle"] != "normal", size=float(s["fontSize"][:-2]),
            ls=0.0 if s["letterSpacing"] == "normal" else float(s["letterSpacing"][:-2]),
            lh=float(s["lineHeight"][:-2]), width=t["contentW"], align=t["textAlign"], lines=t["lines"],
            ink=t["inkWidth"], contentH=t["contentH"]))
json.dump(cases, open(out, "w"))
print(len(cases), "cases; skipped", dict(skipped))
