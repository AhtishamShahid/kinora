#!/usr/bin/env python3
"""CSS features the corpus uses, with counts: `features.py <chromium dir> [1|2]`.

Writes parity/smart-corpus/features.json (batch 2: features-2.json): feature -> [slides, uses], from the elements'
matched styles and markup recorded by record.mjs. Development slides only, so that the list
can guide layout work; the held-out set is only reported as the number of features that
appear in it and nowhere in development.
"""
import collections
import json
import sys
from pathlib import Path

CORPUS = Path(__file__).resolve().parents[2] / "parity/smart-corpus"
suffix = {"1": "", "2": "-2"}[sys.argv[2] if len(sys.argv) > 2 else "1"]
split = json.loads((CORPUS / f"split{suffix}.json").read_text())


def count(names):
    slides, uses = collections.Counter(), collections.Counter()
    for n in names:
        for s in json.loads((Path(sys.argv[1]) / "features" / f"{n}.json").read_text()):
            slides.update(s.keys())
            uses.update(s)
    return {k: [slides[k], uses[k]] for k in sorted(slides, key=lambda k: (-slides[k], k))}


dev, held = count(split["development"]), count(split["held_out"])
rows = ",\n".join(f"  {json.dumps(k, ensure_ascii=False)}: {json.dumps(v)}" for k, v in dev.items())
(CORPUS / f"features{suffix}.json").write_text("{\n" + rows + "\n}\n")
print(f"{len(dev)} features in development; {len(set(held) - set(dev))} more only in held-out slides")
