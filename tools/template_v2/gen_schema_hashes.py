"""sha256 of json.dumps(get_template_schema({"layouts": ...})) for every
bundled template, plus the repeated-top-level-group name of every component.

    cd <upstream>/servers/fastapi && <venv>/bin/python -I \
        <repo>/tools/template_v2/gen_schema_hashes.py <upstream>/templates \
        > <repo>/crates/presenton-server/tests/fixtures/template_v2_schema_hashes.json
"""
import hashlib
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from templates.v2.schema import get_repeated_top_level_group_schema_name, get_template_schema  # noqa: E402

root = sys.argv[1]
out = {}
for name in sorted(os.listdir(root)):
    path = os.path.join(root, name, "template.json")
    if not os.path.isfile(path):
        continue
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    schema = get_template_schema({"layouts": data["layouts"]})
    groups = [
        get_repeated_top_level_group_schema_name(c.get("elements", []))
        for layout in data["layouts"]
        for c in layout.get("components", [])
    ]
    out[name] = {
        "schema_sha256": hashlib.sha256(json.dumps(schema).encode()).hexdigest(),
        "groups": groups,
    }
print(json.dumps(out, indent=1))
