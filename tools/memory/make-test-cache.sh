#!/usr/bin/env bash
# Build a fastembed cache directory that lets mem0 run offline for parity
# recordings and tests:
#   models--Qdrant--all-MiniLM-L6-v2-onnx  -> the icon model shipped upstream
#                                            (servers/fastapi/fastembed_cache)
#   models--Qdrant--bm25                   -> config.json + stopword lists
# The default mem0 embedder (BAAI/bge-small-en-v1.5) is not available offline;
# recordings select MiniLM with MEM0_EMBEDDER_MODEL instead.
# The English stopword list (tests/fixtures/memory/bm25-english.txt) is the NLTK English list (what the Qdrant/bm25
# repository ships); both stacks read the same file, so recordings are
# consistent whatever its exact content.
#
# Usage: make-test-cache.sh <upstream-checkout> <out-dir>
set -euo pipefail
UP=$(realpath "$1"); OUT=$(realpath -m "$2"); ROOT=$(cd "$(dirname "$0")/../.." && pwd)
SRC="$UP/servers/fastapi/fastembed_cache/models--qdrant--all-MiniLM-L6-v2-onnx"
[ -d "$SRC" ] || { echo "missing $SRC" >&2; exit 1; }
rm -rf "$OUT"; mkdir -p "$OUT"
M="$OUT/models--Qdrant--all-MiniLM-L6-v2-onnx"
rev=$(cat "$SRC/refs/main")
mkdir -p "$M/refs" "$M/snapshots/$rev"
echo -n "$rev" > "$M/refs/main"
for f in "$SRC/snapshots/$rev"/*; do ln -s "$(realpath "$f")" "$M/snapshots/$rev/$(basename "$f")"; done

B="$OUT/models--Qdrant--bm25"; brev=0000000000000000000000000000000000000000
mkdir -p "$B/refs" "$B/snapshots/$brev"
echo -n "$brev" > "$B/refs/main"
echo '{}' > "$B/snapshots/$brev/config.json"
for lang in arabic danish dutch finnish french german greek hungarian italian norwegian portuguese romanian russian spanish swedish turkish; do
  : > "$B/snapshots/$brev/$lang.txt"
done
cp "$ROOT/crates/presenton-server/tests/fixtures/memory/bm25-english.txt" "$B/snapshots/$brev/english.txt"
echo "$OUT"
