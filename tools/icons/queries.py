#!/usr/bin/env python3
"""Write the broad icon-query set used to compare icon models (one query per line).

Usage: queries.py <upstream-checkout> <out.txt>

Icon names and tags of the vector store (as words, alone and combined), and the
short texts of the bundled templates (what an icon next to them illustrates).
Deterministic: same checkout, same file.
"""
import json
import re
import sys
from pathlib import Path

upstream, out = Path(sys.argv[1]), Path(sys.argv[2])
queries: dict[str, None] = {}  # ordered set


def add(text: str) -> None:
    text = " ".join(text.split())
    if 2 <= len(text) <= 80:
        queries.setdefault(text)


def texts(node):
    """Template V2 text runs, element names and descriptions."""
    if isinstance(node, dict):
        for key, value in node.items():
            if key == "text" and isinstance(value, str):
                yield value
            elif key == "name" and isinstance(value, str):
                yield value.replace("_", " ")
            else:
                yield from texts(value)
    elif isinstance(node, list):
        for item in node:
            yield from texts(item)


keys = json.loads((upstream / "servers/fastapi/assets/icons-vectorstore.json").read_text())
for key in keys:
    name, _, tags = key.partition("||")
    name = re.sub(r"-(bold|duotone|fill|light|regular|thin)$", "", name).replace("-", " ")
    tags = [t for t in tags.split(",") if t and "*" not in t]
    add(name)
    for tag in tags:
        add(tag)
    if tags:
        add(f"{name} {tags[0]}")
        add(" ".join(tags[:3]))
for template in sorted((upstream / "templates").glob("*/template.json")):
    for text in texts(json.loads(template.read_text())):
        add(text)
out.write_text("".join(q + "\n" for q in queries), encoding="utf-8")
print(f"{len(queries)} queries -> {out}")
