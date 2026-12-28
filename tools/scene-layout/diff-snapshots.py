#!/usr/bin/env python3
"""Box-by-box comparison of native (presenton_scene::layout) and browser (snapshot.js)
BoxSnapshots.

    diff-snapshots.py <browser dir> <native dir> [--only a,b] [--tol 0.5] [--show N] [--prop P]

Per node, in document (pre-) order per slide: tag, rect, size, matrix, text line rects,
styles, font, attrs, content. Reports the share of boxes within the tolerance and the share
that match exactly (|d| < 0.001 px), and the worst offenders.
"""
import argparse
import collections
import difflib
import json
import os
import sys

ap = argparse.ArgumentParser()
ap.add_argument("browser")
ap.add_argument("native")
ap.add_argument("--only")
ap.add_argument("--tol", type=float, default=0.5)
ap.add_argument("--show", type=int, default=15)
ap.add_argument("--prop", help="list mismatches of this style property")
ap.add_argument("--json", help="write the summary as JSON here")
ap.add_argument("--full-charts", action="store_true", help="compare Chart.js-computed chart fields too")
a = ap.parse_args()

EXACT = 0.001
# Written by native layout for its painter; snapshot.js does not record them (EXTRA_PROPERTIES in
# crates/presenton-scene/src/layout/snapshot.rs).
NATIVE_ONLY = {
    "outline-offset", "-webkit-text-stroke-color", "font-optical-sizing", "font-variation-settings",
    "font-feature-settings", "font-variant-caps", "text-decoration-thickness", "text-underline-offset",
    "text-decoration-skip-ink", "paint-order", "isolation", "text-orientation", "border-collapse", "border-image-source", "background-origin", "will-change", "contain",
    "column-rule-style", "column-rule-width", "column-rule-color", "-presenton-line-clamp", "-presenton-column-rules",
}
stats = collections.Counter()
style_bad = collections.Counter()
style_examples = {}
worst = []
per_file = {}


def norm(v):
    if isinstance(v, float) and v.is_integer():
        return int(v)
    if isinstance(v, dict):
        return {k: norm(x) for k, x in v.items()}
    if isinstance(v, list):
        return [norm(x) for x in v]
    return v


# options.scales keys the PPTX chart mapper reads (presenton-export mapper/chart.rs); the
# rest of Chart.js's merged scale defaults and the computed `scales` are not reproduced.
SCALE_KEYS = {"display", "grid", "ticks", "title", "min", "max", "stacked"}


def chart_view(c):
    if not (isinstance(c, dict) and isinstance(c.get("chart"), dict)) or a.full_charts:
        return c
    ch = dict(c["chart"])
    ch.pop("scales", None)
    opts = dict(ch.get("options") or {})
    sc = opts.get("scales")
    if isinstance(sc, dict):
        out = {}
        for k, v in sc.items():
            v = {kk: vv for kk, vv in v.items() if kk in SCALE_KEYS} if isinstance(v, dict) else v
            if isinstance(v, dict):
                for sub, keep in (("grid", {"display"}), ("ticks", {"display", "color", "stepSize"}), ("title", {"display", "text", "color"})):
                    if isinstance(v.get(sub), dict):
                        v[sub] = {kk: vv for kk, vv in v[sub].items() if kk in keep}
            out[k] = v
        opts["scales"] = out
    ch["options"] = opts
    return {**c, "chart": ch}


def rect_d(r1, r2):
    return max(abs(r1[k] - r2[k]) for k in ("x", "y", "w", "h"))


def path_of(nodes, i):
    parts = []
    while i is not None:
        n = nodes[i]
        c = n.get("attrs", {}).get("class", "")
        parts.append(n["tag"] + ("." + c.split()[0] if c else ""))
        i = n.get("parent")
    return ">".join(reversed(parts[:4]))


def text_children(n):
    return [c["text"] for c in n.get("children", []) if isinstance(c, dict) and "text" in c]


names = sorted(f[:-5] for f in os.listdir(a.browser) if f.endswith(".json"))
if a.only:
    names = [n for n in names if n in a.only.split(",")]
for name in names:
    np_ = os.path.join(a.native, name + ".json")
    if not os.path.exists(np_):
        stats["missing_file"] += 1
        continue
    b = json.load(open(os.path.join(a.browser, name + ".json")))
    n = json.load(open(np_))
    fs = collections.Counter()
    if len(b["slides"]) != len(n["slides"]):
        fs["slide_count_mismatch"] += 1
    for si, (bs, ns) in enumerate(zip(b["slides"], n["slides"])):
        bn, nn = bs["nodes"], ns["nodes"]
        bt = [x["tag"] for x in bn]
        nt = [x["tag"] for x in nn]
        pairs = []
        if bt == nt:
            pairs = list(zip(range(len(bn)), range(len(nn))))
        else:
            fs["tree_mismatch_slides"] += 1
            sm = difflib.SequenceMatcher(a=bt, b=nt, autojunk=False)
            for blk in sm.get_matching_blocks():
                pairs += [(blk.a + k, blk.b + k) for k in range(blk.size)]
            fs["unmatched_nodes"] += len(bn) + len(nn) - 2 * len(pairs)
        for bi, ni in pairs:
            x, y = bn[bi], nn[ni]
            fs["boxes"] += 1
            d = rect_d(x["rect"], y["rect"])
            d = max(d, abs(x["size"]["w"] - y["size"]["w"]), abs(x["size"]["h"] - y["size"]["h"]))
            if (x.get("matrix") is None) != (y.get("matrix") is None):
                d = max(d, 99)
            elif x.get("matrix"):
                d = max(d, max(abs(p - q) for p, q in zip(x["matrix"], y["matrix"])) * 100)
            if d <= EXACT:
                fs["exact"] += 1
            if d <= a.tol:
                fs["within"] += 1
            else:
                worst.append((d, name, si, bi, path_of(bn, bi), x["rect"], y["rect"]))
            # Text lines.
            for c1, c2 in zip(
                [c for c in x.get("children", []) if isinstance(c, dict) and "lines" in c],
                [c for c in y.get("children", []) if isinstance(c, dict) and "lines" in c],
            ):
                fs["text_nodes"] += 1
                l1, l2 = c1["lines"], c2["lines"]
                if len(l1) != len(l2) or any(p["text"] != q["text"] for p, q in zip(l1, l2)):
                    fs["text_break_mismatch"] += 1
                    worst.append((50, name, si, bi, "LINES " + path_of(bn, bi), [p["text"] for p in l1][:4], [q["text"] for q in l2][:4]))
                    continue
                ld = max([rect_d(p["rect"], q["rect"]) for p, q in zip(l1, l2)] or [0])
                fs["lines"] += len(l1)
                if ld <= EXACT:
                    fs["text_exact"] += 1
                if ld <= a.tol:
                    fs["text_within"] += 1
                else:
                    worst.append((ld, name, si, bi, "TEXT " + path_of(bn, bi), [p["rect"] for p in l1][:2], [q["rect"] for q in l2][:2]))
            s1, s2 = x.get("style", {}), {k: v for k, v in y.get("style", {}).items() if k not in NATIVE_ONLY}
            for k in set(s1) | set(s2):
                if s1.get(k) != s2.get(k):
                    style_bad[k] += 1
                    style_examples.setdefault(k, []).append((name, si, path_of(bn, bi), s1.get(k), s2.get(k)))
            fs["style_ok"] += all(s1.get(k) == s2.get(k) for k in set(s1) | set(s2))
            if x.get("font") != y.get("font"):
                fs["font_bad"] += 1
                style_bad["<font>"] += 1
                style_examples.setdefault("<font>", []).append((name, si, path_of(bn, bi), x.get("font"), y.get("font")))
            if x.get("attrs", {}) != y.get("attrs", {}):
                fs["attrs_bad"] += 1
                k1, k2 = x.get("attrs", {}), y.get("attrs", {})
                for k in set(k1) | set(k2):
                    if k1.get(k) != k2.get(k):
                        style_bad["@" + k] += 1
                        style_examples.setdefault("@" + k, []).append((name, si, path_of(bn, bi), k1.get(k), k2.get(k)))
            if json.dumps(chart_view(norm(x.get("content"))), sort_keys=True) != json.dumps(chart_view(norm(y.get("content"))), sort_keys=True):
                fs["content_bad"] += 1
                style_bad["<content>"] += 1
                style_examples.setdefault("<content>", []).append((name, si, path_of(bn, bi), str(x.get("content"))[:200], str(y.get("content"))[:200]))
    per_file[name] = fs
    stats.update(fs)


def pct(p, q):
    return f"{100.0 * p / q:.2f}%" if q else "n/a"


print(f"{'file':28} {'boxes':>6} {'within':>8} {'exact':>8} {'text≤tol':>9} {'brk':>4} {'tree':>4} {'style':>8}")
for name, fs in per_file.items():
    print(f"{name:28} {fs['boxes']:6} {pct(fs['within'], fs['boxes']):>8} {pct(fs['exact'], fs['boxes']):>8} "
          f"{pct(fs['text_within'], fs['text_nodes']):>9} {fs['text_break_mismatch']:4} {fs['tree_mismatch_slides']:4} {pct(fs['style_ok'], fs['boxes']):>8}")
s = stats
print(f"\nTOTAL boxes {s['boxes']}: within {a.tol}px {pct(s['within'], s['boxes'])}, exact {pct(s['exact'], s['boxes'])}; "
      f"text nodes {s['text_nodes']}: within {pct(s['text_within'], s['text_nodes'])}, exact {pct(s['text_exact'], s['text_nodes'])}, "
      f"line-break mismatches {s['text_break_mismatch']}; tree-mismatch slides {s['tree_mismatch_slides']} (unmatched nodes {s['unmatched_nodes']}); "
      f"styles all-equal {pct(s['style_ok'], s['boxes'])}; font mismatches {s['font_bad']}; attr mismatches {s['attrs_bad']}; content mismatches {s['content_bad']}")
print("\nstyle/attr mismatches by property:")
for k, c in style_bad.most_common(30):
    ex = style_examples[k][0]
    print(f"  {k:32} {c:6}  e.g. {ex[0]}#{ex[1]} {ex[2]}: browser={ex[3]!r} native={ex[4]!r}")
if a.prop:
    for ex in style_examples.get(a.prop, [])[:40]:
        print("   ", ex)
worst.sort(key=lambda w: -w[0])
print("\nworst:")
for w in worst[: a.show]:
    print("  ", w)
if a.json:
    json.dump({"stats": dict(stats), "style_bad": dict(style_bad)}, open(a.json, "w"), indent=1)
