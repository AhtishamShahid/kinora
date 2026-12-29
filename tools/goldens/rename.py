"""The goldens and fixtures are recordings of upstream, which calls itself Presenton. This puts our
product's name in its place, so that they can be compared as they are. Run it after recording:

    python3 tools/goldens/rename.py
"""
import re, subprocess
OURS = "Kinora"
FILES = ["goldens", "crates/presenton-server/tests/fixtures", "crates/presenton-pptx/tests"]
# Not the names of upstream's service and protocol, nor what a file made by upstream says.
NAME = re.compile(r"(?<![\w-])Presenton(?=_(?:Native|Raster)_|\b)(?! Cloud| cloud|-Open-Source|-MCP|-Auth| successfully| authorization| account)")
SKIP = ("goldens/pptx-to-json/", "goldens/contract/46-presenton-cloud.json", "goldens/contract/README.md")
for path in subprocess.check_output(["git", "ls-files", *FILES], text=True).splitlines():
    if path.startswith(SKIP) or path.endswith(".rs"):
        continue
    try:
        with open(path, encoding="utf-8", newline="") as f:
            old = f.read()
    except UnicodeDecodeError:
        continue
    if (new := NAME.sub(OURS, old)) != old:
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(new)
        print(path)
