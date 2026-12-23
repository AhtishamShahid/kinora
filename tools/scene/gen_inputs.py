"""Dump the renderer inputs behind goldens/templates: for every bundled template, the layouts
and fonts exactly as upstream's `GET /api/v1/ppt/template/{id}` serves them (the golden
recorder feeds those to `templateV2UiToHtml(layout, {fonts})`).

Runs upstream's own loader (`templates/default_templates._load_default_template`) in the
measure venv:

    cd <upstream>/servers/fastapi && <venv>/bin/python -I <repo>/tools/scene/gen_inputs.py \
        <upstream>/templates <out.json.gz>
"""

import gzip
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from templates.default_templates import _load_default_template  # noqa: E402
from api.v1.ppt.endpoints.template import _get_template_fonts  # noqa: E402

root, out = sys.argv[1], sys.argv[2]
corpus = []
for name in sorted(os.listdir(root)):
    d = os.path.join(root, name)
    if not os.path.isfile(os.path.join(d, "template.json")):
        continue
    t = _load_default_template(__import__("pathlib").Path(d))
    layouts = t.layouts
    if isinstance(layouts, dict):
        layouts = layouts.get("layouts", [])
    corpus.append({"template": t.id, "fonts": _get_template_fonts(t), "layouts": layouts})
data = json.dumps(corpus, ensure_ascii=False, separators=(",", ":"), sort_keys=False).encode()
with gzip.GzipFile(out, "wb", compresslevel=9, mtime=0) as f:
    f.write(data)
print(f"{sum(len(c['layouts']) for c in corpus)} layouts, {len(data)} bytes raw", file=sys.stderr)
