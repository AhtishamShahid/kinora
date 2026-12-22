#!/usr/bin/env python3
"""Write the tables Python's `html.unescape` uses, for the Rust port.

Output: crates/presenton-server/src/generation/html_entities.txt, one entry per
line, tab-separated:
    e <name> <hex code points joined by '+'>   html.entities.html5 (name as keyed, ';' included when present)
    r <decimal> <hex code points or empty>     html._invalid_charrefs
    c <decimal>                                html._invalid_codepoints
Usage: <python3.11> tools/generation/gen_html_entities.py
"""
import html
from html.entities import html5
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates/presenton-server/src/generation/html_entities.txt"


def cps(s: str) -> str:
    return "+".join(f"{ord(c):x}" for c in s)


lines = [f"e\t{name}\t{cps(value)}" for name, value in sorted(html5.items())]
lines += [f"r\t{num}\t{cps(value)}" for num, value in sorted(html._invalid_charrefs.items())]
lines += [f"c\t{num}" for num in sorted(html._invalid_codepoints)]
OUT.write_text("\n".join(lines) + "\n")
print(f"wrote {len(lines)} lines to {OUT}")
