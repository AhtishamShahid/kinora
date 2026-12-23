#!/usr/bin/env python3
"""Script-free export documents of the Smart corpus, to score a layout engine on its own.

    python3 tools/smart-corpus/static.py --in <dir of NAME.html> --refs <chromium dir> --out <dir> [--flatten]

Takes the documents build.py wrote and puts in statically what the page's scripts do in
Chromium: the slide HTML itself, the stylesheet Tailwind generated (<refs>/css/NAME.css) and
the canvas attributes Chart.js sets (<refs>/charts/NAME.json). Slide scripts stay in the tree,
inert, because `:last-child` and friends see them. Loading the result in Chromium gives the
recorded layout again (the control run in parity/smart-corpus/README.md). --flatten also
rewrites the stylesheet as plain rules (flatten.py).
"""
import argparse
import json
import re
from pathlib import Path

from flatten import flatten


def static(html, css, charts):
    m = re.search(r"<script>window\.__PRESENTON_DECK__=(.*?);</script>", html, re.S)
    deck = json.loads(m[1])
    slides = deck["smart"]
    assert len(slides) == len(charts)
    for slide, canvases in zip(slides, charts):
        body = re.sub(r"<script\b", '<script type="text/plain"', slide["html"], flags=re.I)
        for c in canvases:
            body, n = re.subn(r"<canvas\b[^>]*\bid=([\"'])" + re.escape(c["id"]) + r"\1[^>]*>", lambda _: c["tag"], body)
            assert n == 1, c["id"]
        opening = re.compile(r'(<div data-smart-slide-instance="' + re.escape(slide["instanceId"]) + r'"[^>]*>)')
        html, n = opening.subn(lambda o: o[1] + body, html)
        assert n == 1, slide["instanceId"]
    deck.update(smart=[], tailwind=None)
    config = json.dumps(deck, ensure_ascii=False).replace("<", "\\u003c")
    html = html.replace(m[0], f"<script>window.__PRESENTON_DECK__={config};</script>")
    head, sep, rest = html.partition("</head>")
    return f"{head}<style>{css}</style>{sep}{rest}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--in", dest="src", required=True)
    ap.add_argument("--refs", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--flatten", action="store_true")
    a = ap.parse_args()
    out, refs = Path(a.out), Path(a.refs)
    out.mkdir(parents=True, exist_ok=True)
    for p in sorted(Path(a.src).glob("*.html")):
        css = (refs / "css" / f"{p.stem}.css").read_text()
        doc = static(p.read_text(), flatten(css) if a.flatten else css, json.loads((refs / "charts" / f"{p.stem}.json").read_text()))
        (out / p.name).write_text(doc)


if __name__ == "__main__":
    main()
