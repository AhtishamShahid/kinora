"""Compares two directories of .rgb dumps (pillow_reference.py vs the Rust
probe): size, exact-match pixel share, max and mean channel difference.

Usage: python3 tools/documents/compare_rgb.py <reference dir> <candidate dir>
"""
import pathlib
import sys

ref, cand = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
for r in sorted(ref.glob("*.rgb")):
    c = cand / r.name
    name = r.name[:-4]
    if not c.exists():
        print(f"{name:28} MISSING")
        continue
    rh, rd = r.read_bytes().split(b"\n", 1)
    ch, cd = c.read_bytes().split(b"\n", 1)
    if rh != ch:
        print(f"{name:28} SIZE {rh.decode()} vs {ch.decode()}")
        continue
    diffs = [abs(a - b) for a, b in zip(rd, cd)]
    px_diff = sum(1 for i in range(0, len(diffs), 3) if diffs[i] or diffs[i + 1] or diffs[i + 2])
    status = "IDENTICAL" if not px_diff else f"{px_diff}/{len(diffs) // 3} px differ, max {max(diffs)}, mean {sum(diffs) / len(diffs):.3f}"
    print(f"{name:28} {status}")
