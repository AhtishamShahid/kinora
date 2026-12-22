"""Diff two run.sh outputs: every recorded LLM request (the tool results the
model saw) and the final state of both decks."""
import json
import re
import sys

U = re.compile(r"[0-9a-f]{8}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{12}")
TS = re.compile(r"\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(\.\d+)?([+-]\d\d:\d\d|Z)?")


def norm(v):
    s = json.dumps(v, sort_keys=True, ensure_ascii=False)
    return json.loads(TS.sub("<ts>", U.sub("<uuid>", s)))


def first_diff(a, b, path="$"):
    if type(a) is not type(b):
        return f"{path}: {json.dumps(a)[:300]} | {json.dumps(b)[:300]}"
    if isinstance(a, dict):
        for k in sorted(set(a) | set(b)):
            if k not in a or k not in b:
                return f"{path}.{k}: missing on {'left' if k not in a else 'right'}: {json.dumps(a.get(k, b.get(k)))[:300]}"
            d = first_diff(a[k], b[k], f"{path}.{k}")
            if d:
                return d
    elif isinstance(a, list):
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}[{i}]")
            if d:
                return d
        if len(a) != len(b):
            return f"{path}: length {len(a)} vs {len(b)}"
    elif a != b:
        if isinstance(a, str) and a.startswith("{"):
            try:
                return first_diff(json.loads(a), json.loads(b), path + "<json>")
            except ValueError:
                pass
        return f"{path}: {json.dumps(a)[:300]} | {json.dumps(b)[:300]}"
    return None


left, right = sys.argv[1], sys.argv[2]
ok = True
lr = [json.loads(x) for x in open(left + "/rec/requests.jsonl")]
rr = [json.loads(x) for x in open(right + "/rec/requests.jsonl")]
print("requests", len(lr), len(rr))
for i, (a, b) in enumerate(zip(lr, rr)):
    d = first_diff(norm(a["body"]), norm(b["body"]))
    if d:
        ok = False
        print(f"req {i}: {d}")
lo, ro = json.load(open(left + "/out.json")), json.load(open(right + "/out.json"))
for key in ("turns", "standard", "smart"):
    d = first_diff(norm(lo[key]), norm(ro[key]))
    if d:
        ok = False
        print(f"{key}: {d}")
print("IDENTICAL" if ok and len(lr) == len(rr) else "DIFFERENT")
