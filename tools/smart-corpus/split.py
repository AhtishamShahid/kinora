#!/usr/bin/env python3
"""Draw the development / held-out split once: parity/smart-corpus/split.json.

Whole decks are drawn (slides of one deck share their components), at random with a fixed
seed, among the decks written for this corpus. Reused decks always go to development: the
native engine has already been changed against some of them. An existing split.json is never
overwritten; decks added later are drawn separately (their names must not be moved between sets).
"""
import json
import random
import sys
from pathlib import Path

CORPUS = Path(__file__).resolve().parents[2] / "parity/smart-corpus"
SEED = 20261223
out = CORPUS / "split.json"
if out.exists():
    sys.exit(f"{out} exists; the split is drawn once")
n = {p.parent.name: json.loads(p.read_text())["n_slides"] for p in (CORPUS / "decks").glob("*/brief.json")}
new = sorted(d for d in n if not d.startswith("reused-"))
rng = random.Random(SEED)
rng.shuffle(new)
target, held, size = sum(n.values()) / 3, [], 0
for d in new:
    if size + n[d] <= target + 1:
        held.append(d)
        size += n[d]
out.write_text(json.dumps({"seed": SEED, "unit": "deck", "held_out": sorted(held), "development": sorted(set(n) - set(held))}, indent=1) + "\n")
print(f"held out {size}/{sum(n.values())} slides: {sorted(held)}")
