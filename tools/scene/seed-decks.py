#!/usr/bin/env python3
"""Seed an old-stack database (tools/old-stack/start-full.sh workdir) with export test decks.

One v2-standard presentation per template of the golden corpus, its slides being every layout of
the template (``ui`` = the layout, exactly as crates/presenton-scene/tests/fixtures/template-inputs.json.gz
holds it), with the template's fonts and theme; plus a mixed deck (Template V2, Smart HTML with a
Chart.js script, a blank V1 slide) to exercise the other deck paths.

Presentation ids are deterministic (uuid5 of the deck name). Prints ``name id`` per deck.

Usage: seed-decks.py <fastapi.db> <template-inputs.json.gz> <upstream templates dir>
"""
import gzip
import json
import sqlite3
import sys
import uuid
from datetime import datetime, timezone
from pathlib import Path

NS = uuid.UUID("6f0c3f3e-6c43-4f5b-9a55-5c2b0d9b0e11")

SMART_HTML = """
<div class="flex h-full w-full flex-col gap-6 bg-slate-50 p-16">
  <h1 class="text-5xl font-bold text-slate-900">Quarterly results</h1>
  <p class="max-w-3xl text-xl text-slate-600">Revenue grew in every region; <strong>EMEA</strong> led.</p>
  <div class="h-[360px] w-[720px]"><canvas id="rev"></canvas></div>
</div>
<script>
new Chart(document.getElementById("rev"), {type: "bar", data: {labels: ["Q1", "Q2", "Q3", "Q4"],
  datasets: [{label: "Revenue", data: [12, 19, 7, 15], backgroundColor: "#4f46e5"}]},
  options: {animation: false, responsive: false, maintainAspectRatio: false}});
</script>
"""


def now():
    return datetime(2026, 1, 1, tzinfo=timezone.utc).isoformat(sep=" ")


def insert_deck(db, name, fonts, theme, slides):
    pid = uuid.uuid5(NS, name).hex
    db.execute("DELETE FROM slides WHERE presentation = ?", (pid,))
    db.execute("DELETE FROM presentations WHERE id = ?", (pid,))
    db.execute(
        "INSERT INTO presentations (id, content, n_slides, language, title, created_at, updated_at, theme, version, fonts,"
        " generation_mode) VALUES (?, '', ?, 'English', ?, ?, ?, ?, 'v2-standard', ?, 'standard')",
        (pid, len(slides), name, now(), now(), json.dumps(theme) if theme else None, json.dumps(fonts) if fonts else None),
    )
    for i, slide in enumerate(slides):
        sid = uuid.uuid5(NS, f"{name}/{i}").hex
        db.execute(
            'INSERT INTO slides (id, presentation, layout_group, layout, "index", content, html_content, speaker_note, ui)'
            " VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (sid, pid, slide["group"], slide["layout"], i, json.dumps(slide.get("content", {})), slide.get("html"),
             slide.get("note"), json.dumps(slide["ui"]) if slide.get("ui") is not None else None),
        )
    print(name, pid)


def main():
    db_path, inputs, templates = sys.argv[1:4]
    db = sqlite3.connect(db_path)
    corpus = json.loads(gzip.open(inputs).read())
    for t in corpus:
        theme = json.loads((Path(templates) / t["template"] / "template.json").read_text()).get("theme")
        slides = [{"group": t["template"], "layout": layout.get("id") or f"layout-{i}", "ui": layout,
                   "note": f"Notes for {t['template']} {i} & <more>"} for i, layout in enumerate(t["layouts"])]
        insert_deck(db, t["template"], t["fonts"], theme, slides)
    first = corpus[0]
    insert_deck(db, "mixed", first["fonts"], {"colors": {"primary": "#123456", "graph_0": "#abcdef"},
                                              "fonts": {"textFont": {"name": "Montserrat", "url": "/app_data/templates/civic/static/Montserrat Regular.ttf"}}}, [
        {"group": first["template"], "layout": "v2", "ui": first["layouts"][0], "note": "first"},
        {"group": "smart-html", "layout": "smart", "html": SMART_HTML, "note": None},
        {"group": "custom-x", "layout": "custom-blank", "ui": {}, "note": "blank"},
        {"group": first["template"], "layout": "v2b", "ui": first["layouts"][1]},
    ])
    font = {"family": "Montserrat", "size": 28, "color": "#1f2937"}
    math_ui = {"background": "#ffffff", "elements": [
        {"type": "text", "position": {"x": 80, "y": 60}, "size": {"width": 1100, "height": 80}, "font": font,
         "runs": [{"text": "Euler: "}, {"type": "latex", "latex": "e^{i\\pi} + 1 = 0", "display_mode": False},
                  {"text": " and more"}]},
        {"type": "text", "position": {"x": 80, "y": 180}, "size": {"width": 1100, "height": 160}, "font": font,
         "runs": [{"type": "latex", "latex": "$$\\int_0^1 x^2\\,dx = \\frac{1}{3}$$", "display_mode": True}]},
        {"type": "text-list", "position": {"x": 80, "y": 380}, "size": {"width": 500, "height": 200}, "font": font,
         "marker": "bullet", "items": ["Plain item", [{"type": "latex", "latex": "\\sqrt{2}", "display_mode": False}]]},
        {"type": "table", "position": {"x": 640, "y": 380}, "size": {"width": 520, "height": 200}, "font": font,
         "columns": ["Symbol", "Value"], "rows": [["pi", {"runs": [{"type": "latex", "latex": "\\pi \\approx 3.14",
                                                                     "display_mode": False}]}]]},
    ]}
    insert_deck(db, "math", first["fonts"], None, [{"group": "math", "layout": "math", "ui": math_ui}])
    db.commit()


if __name__ == "__main__":
    main()
