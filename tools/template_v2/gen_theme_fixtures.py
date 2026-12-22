"""Theme profile / deterministic selection / materialized theme for every
bundled template (compared by sha256 of the JSON dump).

    cd <upstream>/servers/fastapi && <venv>/bin/python -I \
        <repo>/tools/template_v2/gen_theme_fixtures.py <upstream>/templates \
        > <repo>/crates/presenton-server/tests/fixtures/template_v2_theme.json
"""
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from templates.v2 import theme as T  # noqa: E402
from templates.v2.models.layouts import SlideLayouts  # noqa: E402

root = sys.argv[1]
out = {}
for name in sorted(os.listdir(root)):
    path = os.path.join(root, name, "template.json")
    if not os.path.isfile(path):
        continue
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    layouts = SlideLayouts.model_validate({"layouts": data["layouts"]})
    fonts = data.get("fonts") or {}
    profile = T.build_theme_profile(layouts, fonts)
    prompt_profile = profile.model_dump(mode="json", exclude_none=True)
    for font in prompt_profile.get("fonts", []):
        font.pop("url", None)
    selection = T.select_theme_roles_deterministically(profile)
    out[name] = {
        "fonts": fonts,
        "prompt": json.dumps(prompt_profile, separators=(",", ":")),
        "selection": selection.model_dump(mode="json"),
        "theme": T.materialize_theme(profile, selection).model_dump(mode="json"),
    }
print(json.dumps(out, indent=1))
