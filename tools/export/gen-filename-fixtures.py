"""Fixtures for crates/presenton-server/src/export/filename.rs.

`fastapi`: upstream's title pipeline before the export runtime
(`safe_export_basename(sanitize_filename(name))`, pathvalidate 3.3.1), run on
the measure venv:

    $VENV/bin/python -I tools/export/gen-filename-fixtures.py > crates/presenton-server/src/export/fixtures/filenames.json

`runtime` (export-core's own file naming, recorded black-box with
`tools/export/probe-names.mjs`) is merged from the probe output if given as argv[1].
"""
import json
import sys

sys.path.insert(0, sys.argv[2]) if len(sys.argv) > 2 else None
from pathvalidate import sanitize_filename  # noqa: E402
import hashlib  # noqa: E402

MAX_EXPORT_BASENAME_BYTES = 200


def safe_export_basename(name, max_bytes=MAX_EXPORT_BASENAME_BYTES):
    name = (name or "").strip() or "presentation"
    encoded = name.encode("utf-8")
    if len(encoded) <= max_bytes:
        return name
    suffix = hashlib.md5(encoded).hexdigest()[:8]
    budget = max_bytes - len(suffix) - 1
    truncated = encoded[:budget].decode("utf-8", errors="ignore").rstrip()
    return f"{truncated}_{suffix}" if truncated else suffix


TITLES = [
    "Coffee 2026", "  lead  trail  ", 'a/b\\c:d*e?f"g<h>i|j', "Ünïcödé façade — dash", "日本語 タイトル",
    "dots.in.name", "under_score-dash", "Hello, World! (v2) #1 & more", "tab\tnew\nline", "a  b   c",
    "-leading-dash", "trailing.", "trailing . ", "émoji 🎉 party", "CON", "con", "CON.txt", "LPT1", "nul ",
    "100% sure; yes", "a+b=c", "quote's", ".", "..", "...", "???", " ", "\x7fdel", "x\x00y",
    "L" * 250, "word " * 60, "é" * 150, "日本" * 60, "ab " * 80 + "é", "a" * 199 + "é", "a" * 198 + "日",
    "Content market growth customers strategy quarterly results drive clear value across teams with",
    "Title", "Table of Contents", "Coffee Market Overview",
]

out = {"fastapi": [{"title": t, "basename": safe_export_basename(sanitize_filename(t.strip()))} for t in TITLES if t.strip()]}
if len(sys.argv) > 1 and sys.argv[1] != "-":
    out["runtime"] = [json.loads(line) for line in open(sys.argv[1], encoding="utf-8") if line.strip()]
json.dump(out, sys.stdout, ensure_ascii=False, indent=1)
print()
