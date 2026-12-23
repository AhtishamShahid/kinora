#!/bin/sh
# Paint BoxSnapshots with the native painter and compare with Chromium's screenshots (SSIM).
# usage: visual.sh <render_corpus binary> <dir of snapshot NAME.json> <chromium png dir>
#                  <dir of NAME.html> <upstream src> <out dir>
# Writes <out>/ssim.jsonl for `score.py --ssim`. Given Chromium's own snapshots it measures the
# painter alone, the ceiling for a layout's score.
set -eu
bin=$1 snap=$(realpath "$2") png=$(realpath "$3") html=$4 up=$5 out=$6
ref=$out/ref
rm -rf "$ref"; mkdir -p "$ref"
for f in "$snap"/*.json; do ln -s "$f" "$ref/"; done
for d in "$png"/*/; do ln -s "${d%/}" "$ref/"; done
"$bin" --ref "$ref" --decks "$html" --upstream "$up" --templates "$up/templates" --out "$out/png" --no-pdf > "$out/all.jsonl"
grep '"ssim"' "$out/all.jsonl" > "$out/ssim.jsonl"
