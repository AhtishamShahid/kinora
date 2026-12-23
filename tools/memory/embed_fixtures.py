"""Reference embeddings for the Rust port of mem0's fastembed embedder.

Embeds texts with mem0's `FastEmbedEmbedding` (fastembed `TextEmbedding`,
newline -> space) and writes {"model", "text", "embedding"} lines, gzipped.
Texts: the lemma fixture's texts plus long ones (truncation) and texts with
newlines.

Usage: FASTEMBED_CACHE_PATH=<cache> HF_HUB_OFFLINE=1 venv/bin/python -I \
    tools/memory/embed_fixtures.py <model-name> <lemma.jsonl.gz> <out.jsonl.gz>
"""
import gzip
import json
import os
import sys

from mem0.configs.embeddings.base import BaseEmbedderConfig
from mem0.embeddings.fastembed import FastEmbedEmbedding


def main() -> None:
    model, corpus, out = sys.argv[1:4]
    os.environ.setdefault("HF_HUB_OFFLINE", "1")
    embedder = FastEmbedEmbedding(BaseEmbedderConfig(model=model))
    texts = [json.loads(line)["text"] for line in gzip.open(corpus, "rt")]
    texts += [
        "[slide_edit]\nslide_index=0\nuser_edit_prompt=make it shorter\nedited_slide_content={}",
        " ".join(texts)[:20000] + "\n\n[TRUNCATED]",
        "word " * 600,
        "",
        "Ünïcödé — ⚡ 日本語のテキスト",
    ]
    with gzip.open(out, "wt") as f:
        for t in texts:
            f.write(json.dumps({"model": model, "text": t, "embedding": embedder.embed(t)}) + "\n")


if __name__ == "__main__":
    main()
