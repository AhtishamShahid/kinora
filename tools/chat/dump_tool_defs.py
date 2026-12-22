"""Dump the chat tool definitions (name, description, strict, JSON schema)
for both chat modes, as the upstream ChatTools builds them.

Run from servers/fastapi of the upstream checkout:
  python tools/chat/dump_tool_defs.py <out_dir>
"""
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from llmai.shared.schema import get_schema_as_dict  # noqa: E402
from services.chat.tools import ChatTools  # noqa: E402


class _Mem:
    def __init__(self, kind):
        self.presentation_type = kind


def dump(kind):
    tools = ChatTools(_Mem(kind)).get_tool_definitions()
    out = []
    for t in tools:
        out.append({
            "name": t.name,
            "description": t.description,
            "strict": bool(t.strict),
            "schema": get_schema_as_dict(t.input_schema),
        })
    return out


if __name__ == "__main__":
    out_dir = sys.argv[1]
    for kind in ("standard", "smart"):
        with open(os.path.join(out_dir, f"tools_{kind}.json"), "w") as f:
            json.dump(dump(kind), f, ensure_ascii=False, indent=1)
            f.write("\n")
