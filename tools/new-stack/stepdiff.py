#!/usr/bin/env python3
"""Per-step summary of how a new-stack snapshot differs from its golden.

Usage: stepdiff.py <golden.json> <actual.json>
"""
import json
import sys


def walk(a, b, path, out):
    if type(a) is not type(b):
        out.append(f"{path}: {json.dumps(a)[:120]} != {json.dumps(b)[:120]}")
    elif isinstance(a, dict):
        for k in sorted(set(a) | set(b)):
            if k not in b:
                out.append(f"{path}/{k}: missing (golden {json.dumps(a[k])[:80]})")
            elif k not in a:
                out.append(f"{path}/{k}: extra ({json.dumps(b[k])[:80]})")
            else:
                walk(a[k], b[k], f"{path}/{k}", out)
    elif isinstance(a, list):
        if len(a) != len(b):
            out.append(f"{path}: len {len(a)} != {len(b)}")
        for i, (x, y) in enumerate(zip(a, b)):
            walk(x, y, f"{path}/{i}", out)
    elif a != b:
        out.append(f"{path}: {json.dumps(a)[:120]} != {json.dumps(b)[:120]}")


golden, actual = (json.load(open(p)) for p in sys.argv[1:3])
for g, a in zip(golden, actual):
    out = []
    walk(g, a, "", out)
    if out:
        print(f"step {g['step']} {g['method']} {g['path']}")
        for line in out[:12]:
            print("   ", line)
        if len(out) > 12:
            print(f"    ... {len(out) - 12} more")
if len(golden) != len(actual):
    print(f"step count {len(golden)} != {len(actual)}")
