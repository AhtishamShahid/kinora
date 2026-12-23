#!/usr/bin/env python3
"""Pack recorded Chromium references for the repository, or unpack / check them.

    references.py pack   <chromium dir> [--only a,b]   -> parity/smart-corpus/references/
    references.py unpack <chromium dir> [--only a,b]   <- the same layout record.mjs writes
    references.py check  <chromium dir> [--only a,b]   compare a new recording with the packed one

pack replaces the decks the recording holds and leaves the others alone.

NAME.json.xz holds snapshot, css, charts, features and overflow; NAME/slide-N.webp is the
screenshot, lossless (same pixels as the PNG). Needs Pillow with WebP.
"""
import concurrent.futures
import io
import json
import lzma
import shutil
import sys
from pathlib import Path

from PIL import Image, ImageChops

PACKED = Path(__file__).resolve().parents[2] / "parity/smart-corpus/references"
KINDS = {"snapshot": "json", "css": "css", "charts": "json", "features": "json", "overflow": "json"}


ONLY = None


def wanted(names):
    return sorted(n for n in names if ONLY is None or n in ONLY)


def names(d):
    return wanted(p.stem for p in (d / "snapshot").glob("*.json"))


def packed_names():
    return wanted(f.name[: -len(".json.xz")] for f in PACKED.glob("*.json.xz"))


def texts(d, name):
    return {k: (d / k / f"{name}.{ext}").read_text() for k, ext in KINDS.items() if (d / k / f"{name}.{ext}").exists()}


def packed(name):
    return json.loads(lzma.decompress((PACKED / f"{name}.json.xz").read_bytes()))


def shots(d, name, ext):
    return sorted(d.glob(f"{name}/slide-*.{ext}"), key=lambda p: int(p.stem.split("-")[1]))


def to_webp(job):
    src, dst = job
    buf = io.BytesIO()
    Image.open(src).convert("RGB").save(buf, "WEBP", lossless=True, quality=60, method=4)
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(buf.getvalue())


def pack(d):
    PACKED.mkdir(parents=True, exist_ok=True)
    jobs = []
    for n in names(d):
        shutil.rmtree(PACKED / n, ignore_errors=True)
        raw = json.dumps(texts(d, n), ensure_ascii=False, sort_keys=True).encode()
        (PACKED / f"{n}.json.xz").write_bytes(lzma.compress(raw, preset=9))
        jobs += [(p, PACKED / n / f"{p.stem}.webp") for p in shots(d / "png", n, "png")]
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        list(pool.map(to_webp, jobs))
    print(f"{len(jobs)} slides, {sum(p.stat().st_size for p in PACKED.rglob('*') if p.is_file()) / 1e6:.1f} MB")


def unpack(d):
    for n in packed_names():
        for k, text in packed(n).items():
            (d / k).mkdir(parents=True, exist_ok=True)
            (d / k / f"{n}.{KINDS[k]}").write_text(text)
        (d / "png" / n).mkdir(parents=True, exist_ok=True)
        for p in shots(PACKED, n, "webp"):
            Image.open(p).save(d / "png" / n / f"{p.stem}.png")


def check(d):
    bad = 0
    old = set(packed_names())
    for n in sorted(old | set(names(d))):
        if n not in old or n not in names(d):
            print(f"{n}: only in one of the two")
            bad += 1
            continue
        a, b = packed(n), texts(d, n)
        bad += (wrong := sum(a.get(k) != b.get(k) for k in KINDS))
        if wrong:
            print(f"{n}: differs in {[k for k in KINDS if a.get(k) != b.get(k)]}")
        for p in shots(PACKED, n, "webp"):
            q = d / "png" / n / f"{p.stem}.png"
            if not q.exists() or ImageChops.difference(Image.open(p).convert("RGB"), Image.open(q).convert("RGB")).getbbox():
                print(f"{n}/{p.stem}: pixels differ")
                bad += 1
    print("identical" if not bad else f"{bad} differences")
    return bool(bad)


if __name__ == "__main__":
    if len(sys.argv) == 5 and sys.argv[3] == "--only":
        ONLY = set(sys.argv[4].split(","))
        del sys.argv[3:]
    if len(sys.argv) != 3 or sys.argv[1] not in ("pack", "unpack", "check"):
        sys.exit(__doc__)
    sys.exit({"pack": pack, "unpack": unpack, "check": check}[sys.argv[1]](Path(sys.argv[2])))
