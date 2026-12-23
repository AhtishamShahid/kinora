#!/usr/bin/env python3
"""Score a layout of the Smart corpus against the Chromium reference, slide by slide.

    python3 tools/smart-corpus/score.py --refs <chromium dir> --native <dir of NAME.json>
        [--ssim <render_corpus output lines>] [--batch 1|2|all] [--set development|held_out|all] [--slides]
        [--causes] [--reveal-held-out] [--json <file>]

Boxes, text lines and styles come from tools/scene-layout/diff-snapshots.py, run on one slide
at a time. Percentages are of the reference's boxes / text nodes, so missing ones count as
wrong. Every batch (split.json, split-2.json) and set has its own line; there is no sum over
batches. Held-out slides are only ever printed as totals: --slides and --causes skip them unless
--reveal-held-out is given (not for layout work; see parity/smart-corpus/README.md).
"""
import argparse
import collections
import concurrent.futures
import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DIFF = ROOT / "tools/scene-layout/diff-snapshots.py"
TOL = 0.5
BATCHES = {"1": "split.json", "2": "split-2.json"}


def slides_of(path):
    return json.loads(path.read_text())["slides"] if path.exists() else []


def compare(tmp, name, i, ref, got):
    """diff-snapshots.py on one slide; returns its raw counters."""
    key = f"{name}-{i}"
    for side, slide in (("b", ref), ("n", got)):
        d = tmp / key / side
        d.mkdir(parents=True)
        (d / f"{key}.json").write_text(json.dumps({"version": 1, "slides": [slide] if slide else []}))
    out = tmp / key / "stats.json"
    subprocess.run([sys.executable, DIFF, tmp / key / "b", tmp / key / "n", "--tol", str(TOL), "--show", "0", "--json", out],
                   check=True, stdout=subprocess.DEVNULL)
    r = json.loads(out.read_text())
    s = collections.Counter(r["stats"])
    ref_text = sum(1 for n in ref["nodes"] for c in n.get("children", []) if isinstance(c, dict) and "lines" in c)
    return {"deck": name, "slide": i, "boxes": len(ref["nodes"]), "within": s["within"], "exact": s["exact"],
            "text": ref_text, "wrap_equal": s["text_nodes"] - s["text_break_mismatch"], "text_within": s["text_within"],
            "style_equal": s["style_ok"], "tree_mismatch": s["tree_mismatch_slides"], "style_bad": r["style_bad"]}


def off(a, b):
    d = [abs(a["rect"][k] - b["rect"][k]) for k in "xywh"]
    return max(d[0], d[1]) > TOL, max(d[2], d[3]) > TOL


def origins(ref, got):
    """Boxes where a mismatch starts: wrong although the parent and every earlier sibling are
    right. Yields a label naming the layout situation."""
    a, b = ref["nodes"], got["nodes"]
    if [n["tag"] for n in a] != [n["tag"] for n in b]:
        yield "different box tree"
        return
    seen_bad = set()
    for i, (x, y) in enumerate(zip(a, b)):
        moved, sized = off(x, y)
        if not (moved or sized):
            continue
        p = x.get("parent")
        first = p not in seen_bad
        seen_bad.add(p)
        if not first or (p is not None and any(off(a[p], b[p]))):
            continue
        sx, sy, px = x.get("style", {}), y.get("style", {}), a[p].get("style", {}) if p is not None else {}
        display, parent = sx.get("display", "block"), px.get("display", "block")
        what = "+".join(w for w, on in (("position", moved), ("size", sized)) if on)
        diff = sorted(k for k in set(sx) | set(sy) if sx.get(k) != sy.get(k) and not k.endswith("color")
                      and not k.startswith(("border-top-", "border-bottom-", "border-left-", "border-right-"))) [:3]
        yield f"<{x['tag']}> {display} in {parent}: {what}" + (f" (styles differ: {', '.join(diff)})" if diff else "")


def total(rows):
    t = collections.Counter()
    for r in rows:
        for k in ("boxes", "within", "exact", "text", "wrap_equal", "text_within", "style_equal"):
            t[k] += r[k]
    return t


def line(label, rows):
    t = total(rows)
    def p(a, b):
        return f"{100 * t[a] / t[b]:7.1f}" if t[b] else "      -"
    good = sum(1 for r in rows if r["within"] == r["boxes"] and r["text_within"] == r["text"])
    ss = [r["ssim"] for r in rows if r.get("ssim") is not None]
    return (f"{label:26}{len(rows):7}{t['boxes']:7}{p('within', 'boxes')}{p('exact', 'boxes')}{p('wrap_equal', 'text')}{p('text_within', 'text')}"
            f"{p('style_equal', 'boxes')}{good:8}" + (f"{sum(ss) / len(ss):8.3f}{min(ss):8.3f}" if ss else "       -       -"))


HEAD = f"{'':26}{'slides':>7}{'boxes':>7}{'<=.5px':>7}{'exact':>7}{'wrap=':>7}{'text':>7}{'style=':>7}{'perfect':>8}{'SSIM':>8}{'min':>8}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--refs", required=True)
    ap.add_argument("--native", required=True)
    ap.add_argument("--ssim")
    ap.add_argument("--batch", default="all", choices=["all", *BATCHES])
    ap.add_argument("--set", default="all", choices=["all", "development", "held_out"])
    ap.add_argument("--slides", action="store_true")
    ap.add_argument("--causes", action="store_true")
    ap.add_argument("--reveal-held-out", action="store_true")
    ap.add_argument("--json")
    a = ap.parse_args()
    sets, held = {}, set()
    for batch, file in BATCHES.items():
        split = json.loads((ROOT / "parity/smart-corpus" / file).read_text())
        for s in ("development", "held_out"):
            if a.batch in ("all", batch) and a.set in ("all", s):
                sets[f"batch {batch} {s}"] = split[s]
                if s == "held_out":
                    held.add(f"batch {batch} {s}")
    ssim = {}
    if a.ssim:
        for text in Path(a.ssim).read_text().splitlines():
            r = json.loads(text)
            ssim[r["deck"], r["slide"]] = r["ssim"]
    pairs = {}
    for name in sorted(sum(sets.values(), [])):
        got = slides_of(Path(a.native) / f"{name}.json")
        for i, s in enumerate(slides_of(Path(a.refs) / "snapshot" / f"{name}.json")):
            pairs[name, i] = (s, got[i] if i < len(got) else None)
    with tempfile.TemporaryDirectory() as tmp, concurrent.futures.ThreadPoolExecutor(4) as pool:
        rows = list(pool.map(lambda kv: compare(Path(tmp), *kv[0], *kv[1]), pairs.items()))
    for r in rows:
        r["ssim"] = ssim.get((r["deck"], r["slide"]))
    by_set = {s: [r for r in rows if r["deck"] in names] for s, names in sets.items()}
    print(HEAD)
    for s, rs in by_set.items():
        print(line(s, rs))
    shown = [s for s in by_set if s not in held or a.reveal_held_out]
    if a.slides:
        for s in shown:
            print(f"\n{s}\n{HEAD}")
            for r in by_set[s]:
                print(line(f"{r['deck']}#{r['slide']}", [r]))
    if a.causes:
        for s in shown:
            where, props = collections.defaultdict(set), collections.defaultdict(set)
            for r in by_set[s]:
                key = r["deck"], r["slide"]
                ref, got = pairs[key]
                for label in origins(ref, got) if got else ["slide missing"]:
                    where[label].add(key)
                for k in r["style_bad"]:
                    props[k].add(key)
            for title, table in (("where mismatches start", where), ("style properties that differ", props)):
                print(f"\n{s}: {title} (slides affected)")
                for label, keys in sorted(table.items(), key=lambda kv: (-len(kv[1]), kv[0]))[:45]:
                    d, i = min(keys)
                    print(f"  {len(keys):3}  {label}   e.g. {d}#{i}")
    if a.json:
        keep = [{k: v for k, v in r.items() if k != "style_bad"} for s in by_set if s in shown for r in by_set[s]]
        Path(a.json).write_text(json.dumps({"totals": {s: dict(total(rs)) for s, rs in by_set.items()}, "slides": keep}, indent=1))


if __name__ == "__main__":
    main()
