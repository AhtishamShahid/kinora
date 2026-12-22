#!/usr/bin/env python3
"""Build crates/presenton-llm/data/models.json.gz from llmai's bundled catalog.

llmai ships the full models.dev dump (data/models.json, ~8 MB). The Rust port
only needs the fields llmai's lookups and capability resolution read, so this
keeps, per provider: key, id, name; per model: key, id, name, limit.context,
limit.output, reasoning, tool_call, reasoning_options, interleaved and
last_updated. Order is preserved (lookups depend on it for error messages
only). Output is compact JSON, gzip-compressed (mtime 0, reproducible):

    [[provider_key, provider_id|null, provider_name|null,
      [[model_key, id|null, name|null, context|null, output|null,
        reasoning, tool_call, reasoning_options|null, interleaved|null,
        last_updated|null], ...]], ...]

A null id/name means "same as key"/"same as id" (the upstream defaults).

Usage: <venv>/bin/python tools/llm/compact_models.py [models.json]
"""

from __future__ import annotations

import gzip
import io
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates/presenton-llm/data/models.json.gz"

_MISSING = object()


def source_path() -> Path:
    if len(sys.argv) > 1:
        return Path(sys.argv[1])
    import llmai.models

    return llmai.models.DEFAULT_MODELS_PATH


def main() -> None:
    data = json.loads(source_path().read_text(encoding="utf-8"))
    out = []
    for provider_key, provider in data.items():
        pid = provider.get("id", provider_key)
        pname = provider.get("name", pid)
        models = []
        for model_key, model in provider["models"].items():
            mid = model.get("id", model_key)
            mname = model.get("name", mid)
            limit = model.get("limit")
            limit = limit if isinstance(limit, dict) else {}
            models.append([
                model_key,
                None if mid == model_key else mid,
                None if mname == mid else mname,
                limit.get("context"),
                limit.get("output"),
                model.get("reasoning"),
                model.get("tool_call"),
                model.get("reasoning_options"),
                model.get("interleaved"),
                model.get("last_updated"),
            ])
        out.append([provider_key, None if pid == provider_key else pid, None if pname == pid else pname, models])
    raw = json.dumps(out, ensure_ascii=False, separators=(",", ":")).encode()
    buf = io.BytesIO()
    with gzip.GzipFile(fileobj=buf, mode="wb", compresslevel=9, mtime=0) as gz:
        gz.write(raw)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_bytes(buf.getvalue())
    print(f"{OUT}: {len(raw)} bytes raw, {len(buf.getvalue())} bytes gzip")


if __name__ == "__main__":
    main()
