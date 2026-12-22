"""Export utils/infographic_catalog.py's INFOGRAPHIC_CATALOG as JSON
(crates/presenton-server/src/chat/data/infographic_catalog.json).

Run from servers/fastapi of the upstream checkout:
  python tools/chat/dump_infographic_catalog.py <out.json>
"""
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from utils.infographic_catalog import INFOGRAPHIC_CATALOG  # noqa: E402

with open(sys.argv[1], "w", encoding="utf-8") as f:
    json.dump(list(INFOGRAPHIC_CATALOG), f, ensure_ascii=False, indent=1)
    f.write("\n")
