"""Copy capture.py output into the repository: the test fixtures, and the
tool lists (exact wire key order, legacy and 2026-07-28 transports) that
src/mcp embeds.

  python3 tools/mcp/extract_runtime.py <capture_out_dir>
"""
import json
import os
import shutil
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SRC = os.path.join(ROOT, "crates/presenton-server/src/mcp")
FIX = os.path.join(ROOT, "crates/presenton-server/tests/fixtures/mcp")


def main():
    out = sys.argv[1]
    os.makedirs(FIX, exist_ok=True)
    for name in ("wire_cases.json", "protocol_both.json", "protocol_standard.json", "protocol_smart.json"):
        shutil.copy(os.path.join(out, name), os.path.join(FIX, name))
    cases = {c["name"]: c for c in json.load(open(os.path.join(out, "wire_cases.json")))}
    legacy = cases["tools_list"]["resp_body"].split("data: ", 1)[1].strip()
    legacy_tools = json.loads(legacy)["result"]["tools"]
    modern_tools = json.loads(cases["m_tools_list"]["resp_body"])["result"]["tools"]
    for name, tools in (("tools_legacy.json", legacy_tools), ("tools_modern.json", modern_tools)):
        with open(os.path.join(SRC, name), "w") as f:
            json.dump(tools, f, ensure_ascii=False, separators=(",", ":"))
            f.write("\n")


if __name__ == "__main__":
    main()
