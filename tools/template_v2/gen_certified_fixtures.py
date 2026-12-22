"""Deterministic certified-generation fixtures from the bundled templates.

For each bundled template layout, the component elements are flattened into
a RawSlideLayout and compiled through `_fallback_slide_layout` (text growth
on); the semantic payload, the compiled layout and the merged/deduplicated components are hashed.

    cd <upstream>/servers/fastapi && <venv>/bin/python -I \
        <repo>/tools/template_v2/gen_certified_fixtures.py <upstream>/templates \
        > <repo>/crates/presenton-server/tests/fixtures/template_v2_certified.json

Set FULL=1 to also write the payloads and compiled layouts (for debugging).
"""
import hashlib
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from templates.v2 import certified_generation as cg  # noqa: E402
from templates.v2.models.layouts import RawSlideLayout, SlideLayouts  # noqa: E402


def sha(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


root = sys.argv[1]
out = {}
for name in sorted(os.listdir(root)):
    path = os.path.join(root, name, "template.json")
    if not os.path.isfile(path):
        continue
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    layouts = SlideLayouts.model_validate({"layouts": data["layouts"]})
    cases = []
    for layout in layouts.layouts:
        elements = []
        for component in layout.components:
            for element in component.model_dump(mode="json", exclude_none=True)["elements"]:
                elements.append(element)
        raw = RawSlideLayout.model_validate({"id": layout.id, "description": layout.description, "elements": elements})
        payload, paths = cg._semantic_generation_payload(raw, data.get("fonts") or {})
        try:
            compiled = cg._replace_content_image_urls(cg._fallback_slide_layout(raw)).model_dump(mode="json", exclude_none=True)
        except Exception as exc:  # noqa: BLE001
            compiled = {"error": f"{type(exc).__name__}: {exc}"}
        case = {
            "payload_sha": hashlib.sha256(json.dumps(payload, indent=2).encode()).hexdigest(),
            "paths": sorted(paths),
            "compiled_sha": sha(compiled),
        }
        if os.environ.get("FULL"):
            case.update(payload=json.dumps(payload, indent=2), compiled=compiled)
        cases.append(case)
    merged = cg._deduplicate_merged_components(
        cg._build_merged_components([c for l in layouts.layouts for c in l.components], [])
    ).model_dump(mode="json", exclude_none=True)
    summaries = [
        cg._component_clustering_summary(c, index=i)
        for i, c in enumerate([c for l in layouts.layouts for c in l.components])
    ]
    out[name] = {
        "fonts": data.get("fonts") or {},
        "cases": cases,
        "merged_sha": sha(merged),
        "merged_ids": [c["id"] for c in merged["components"]],
        "summaries_sha": hashlib.sha256(json.dumps({"components": summaries}, indent=2).encode()).hexdigest(),
    }
json.dump(out, sys.stdout, indent=None if os.environ.get("FULL") else 0)
