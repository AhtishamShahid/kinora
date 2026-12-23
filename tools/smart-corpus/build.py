#!/usr/bin/env python3
"""Validate the Smart corpus and build each deck's export document.

    <python3.11 venv> tools/smart-corpus/build.py --upstream <upstream src> --out <work dir>
        [--deck-document <binary>] [--only a,b]

For every parity/smart-corpus/decks/NAME:
  * parses response.html with upstream's own parse_smart_presentation_html (every validator
    the server runs; crates/presenton-server/src/generation/smart.rs is its port), so the
    slide HTML is exactly what would be stored;
  * writes <out>/json/NAME.json (as /api/export-presentation-data returns it);
  * writes <out>/html/NAME.html with presenton-scene's `deck-document` example, the same
    `deck_document()` the exporter calls.
Exits 1 if any deck fails validation.
"""
import argparse
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CORPUS = ROOT / "parity/smart-corpus"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--upstream", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--deck-document", default=str(ROOT / "target/release/examples/deck-document"))
    ap.add_argument("--only")
    a = ap.parse_args()
    sys.path.insert(0, str(Path(a.upstream) / "servers/fastapi"))
    from fastapi import HTTPException
    from utils.llm_calls.generate_smart_presentation import normalize_smart_slide_html, parse_smart_presentation_html

    out = Path(a.out)
    for d in ("json", "html"):
        (out / d).mkdir(parents=True, exist_ok=True)
    names = sorted(p.name for p in (CORPUS / "decks").iterdir() if p.is_dir())
    if a.only:
        names = [n for n in names if n in a.only.split(",")]
    pairs, failed, total = [], 0, 0
    for name in names:
        brief = json.loads((CORPUS / "decks" / name / "brief.json").read_text())
        response = (CORPUS / "decks" / name / "response.html").read_text()
        try:
            if brief.get("position_check", True):
                title, slides = parse_smart_presentation_html(
                    response,
                    expected_slide_count=brief["n_slides"],
                    include_title_slide=brief["include_title_slide"],
                    include_table_of_contents=brief["include_table_of_contents"],
                )
            else:
                # Collections of single slides: every per-slide validator, no title/TOC order.
                import re
                title = re.search(r"PRESENTATION_TITLE:\s*(.*?)\s*-->", response)[1]
                blocks = re.findall(r"<!-- SLIDE_START -->\s*(.*?)\s*<!-- SLIDE_END -->", response, re.S)
                assert len(blocks) == brief["n_slides"]
                slides = [{"title": f"Slide {i + 1}", "html": normalize_smart_slide_html(b)} for i, b in enumerate(blocks)]
        except HTTPException as e:
            print(f"FAIL {name}: {e.detail}")
            diagnose(response, normalize_smart_slide_html, HTTPException)
            failed += 1
            continue
        deck = {
            "id": name, "version": "v1", "title": title, "language": brief["language"], "fonts": brief["fonts"], "theme": None,
            "slides": [{"id": f"{name}-{i}", "index": i, "layout": "smart-html", "layout_group": "smart-html",
                        "content": {"title": s["title"]}, "html_content": s["html"], "speaker_note": "", "ui": None}
                       for i, s in enumerate(slides)],
        }
        total += len(slides)
        (out / "json" / f"{name}.json").write_text(json.dumps(deck, ensure_ascii=False))
        pairs += [str(out / "json" / f"{name}.json"), str(out / "html" / f"{name}.html")]
    if pairs:
        subprocess.run([a.deck_document, "http://presenton.export", *pairs], check=True, stdout=subprocess.DEVNULL)
    print(f"{len(pairs) // 2} decks, {total} slides valid; {failed} decks failed")
    sys.exit(1 if failed else 0)


def diagnose(response, normalize, error):
    import re
    for i, b in enumerate(re.findall(r"<!-- SLIDE_START -->\s*(.*?)\s*<!-- SLIDE_END -->", response, re.S)):
        try:
            normalize(b)
        except error as e:
            print(f"  slide {i}: {e.detail}")


if __name__ == "__main__":
    main()
