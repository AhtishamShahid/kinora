#!/usr/bin/env python3
"""Record what Chromium makes of the pages in crates/presenton-scene/tests/fixtures/css-layout.

usage: css-layout.py [group ...]      (NODE_PATH must lead to playwright)

Each fixture is a list of cases, one a line: `html`, and as recorded here `boxes` (tag, x, y, w, h
of every element in document order) and `text` (text, x, y, w, h of every line fragment). Cases
with a `gap` are ones the native layout must own up to instead of matching. To add a case, add a
line with `html` alone and run this; crates/presenton-scene/tests/css_layout.rs does the rest.
"""

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
FIXTURES = HERE.parent.parent / "crates/presenton-scene/tests/fixtures/css-layout"
# The same page as in css_layout.rs.
PAGE = (
    '<!DOCTYPE html><html lang=en data-presenton-deck=ready><head><meta charset=utf-8><style>'
    "body{margin:0}.s{width:600px;min-height:20px;position:relative;font:16px/1.5 Inter;display:flow-root}"
    "</style></head><body><div id=presentation-slides-wrapper>%s</div></body></html>"
)


def rect(r):
    return [round(r.get(k, 0), 3) for k in "xywh"]


def record(groups):
    with tempfile.TemporaryDirectory() as tmp:
        pages, out = Path(tmp, "in"), Path(tmp, "out")
        pages.mkdir()
        cases = {}
        for group in groups:
            cases[group] = json.loads((FIXTURES / f"{group}.json").read_text())
            slides = "".join(f"<div class=s>{c['html']}</div>" for c in cases[group])
            (pages / f"{group}.html").write_text(PAGE % slides)
        # No upstream files are needed: the pages use installed fonts only.
        browser = ["node", HERE / "browser-snapshot.mjs", "--upstream", tmp, "--templates", tmp]
        subprocess.run([*browser, "--in", pages, "--out", out], check=True)
        for group in groups:
            slides = json.loads((out / f"{group}.json").read_text())["slides"]
            assert len(slides) == len(cases[group]), group
            for case, slide in zip(cases[group], slides):
                nodes = slide["nodes"]
                if "gap" in case:
                    continue
                case["boxes"] = [[n["tag"], *rect(n["rect"])] for n in nodes[1:]]
                texts = [t for n in nodes for t in n.get("children", []) if isinstance(t, dict)]
                case["text"] = [[li["text"], *rect(li["rect"])] for t in texts for li in t.get("lines", [])]
                case["height"] = nodes[0]["rect"]["h"]
            lines = ",\n".join(json.dumps(c, ensure_ascii=False, separators=(",", ":")) for c in cases[group])
            (FIXTURES / f"{group}.json").write_text(f"[\n{lines}\n]\n")


if __name__ == "__main__":
    os.environ.setdefault("NODE_PATH", "")
    record(sys.argv[1:] or sorted(p.stem for p in FIXTURES.glob("*.json")))
