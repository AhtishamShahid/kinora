#!/usr/bin/env python3
"""Mark parity.toml API items covered by contract scenarios as status=harness and attach the test name."""
import json, re, tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
inv_path = ROOT / "parity/parity.toml"
items = tomllib.loads(inv_path.read_text())["item"]

def route_regex(path):
    return re.compile("^" + re.sub(r"\\\{[^}]+\\\}", "[^/]+", re.escape(path)) + "$")

routes = [(i, i["id"].split(":", 1)[1].split(" ", 1)) for i in items if i["id"].startswith("api:")]
compiled = [(i, m, route_regex(p)) for i, (m, p) in routes]

for sc in sorted((ROOT / "parity/scenarios").glob("*.json")):
    data = json.loads(sc.read_text())
    for step in data["steps"]:
        path = re.sub(r"\$\{[^}]+\}", "X", step["path"].split("?")[0])
        for item, method, rx in compiled:
            if method == step["method"] and rx.match(path):
                test = f"contract:{data['name']}"
                item.setdefault("tests", [])
                if test not in item["tests"]:
                    item["tests"].append(test)
                if item.get("status", "todo") == "todo":
                    item["status"] = "harness"

header = [l for l in inv_path.read_text().splitlines() if l.startswith("#")]
out = header + [""]
for i in items:
    out += ["[[item]]"] + [f"{k} = {json.dumps(i.get(k, [] if k == 'tests' else ''))}" for k in ("id", "area", "desc", "status", "tests")] + [""]
inv_path.write_text("\n".join(out))
print(sum(1 for i in items if i.get("status") == "harness"), "items now covered by harness")
