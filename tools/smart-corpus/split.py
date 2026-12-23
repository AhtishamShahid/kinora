#!/usr/bin/env python3
"""Draw the development / held-out split of a batch once: `split.py 1|2`.

Batch 1 is in parity/smart-corpus/split.json, batch 2 in split-2.json (briefs say `"batch": 2`).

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
DRAWS = {1: ("split.json", 20261223, 1 / 3), 2: ("split-2.json", 20261224, 2 / 5)}
batch = int(sys.argv[1]) if sys.argv[1:] in (["1"], ["2"]) else sys.exit(__doc__)
name, SEED, share = DRAWS[batch]
out = CORPUS / name
if out.exists():
    sys.exit(f"{out} exists; the split is drawn once")
briefs = {p.parent.name: json.loads(p.read_text()) for p in (CORPUS / "decks").glob("*/brief.json")}
n = {d: b["n_slides"] for d, b in briefs.items() if b.get("batch", 1) == batch}
new = sorted(d for d in n if not d.startswith("reused-"))
rng = random.Random(SEED)
rng.shuffle(new)
target, held, size = sum(n.values()) * share, [], 0
for d in new:
    if size + n[d] <= target + 1:
        held.append(d)
        size += n[d]
out.write_text(json.dumps({"seed": SEED, "unit": "deck", "held_out": sorted(held), "development": sorted(set(n) - set(held))}, indent=1) + "\n")
print(f"held out {size}/{sum(n.values())} slides: {sorted(held)}")
