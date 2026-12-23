#!/usr/bin/env bash
# Rasterise two PDFs at 96 dpi (1280x720 px per 960x540 pt page) with pdftoppm and print
# the SSIM of every page pair (render_corpus's `ssim` mode).
# Usage: tools/render/compare-pdf.sh <native.pdf> <chromium.pdf> <work dir>
set -euo pipefail
a=$1; b=$2; work=$3
bin=${RENDER_CORPUS:-target/release/examples/render_corpus}
mkdir -p "$work/a" "$work/b"
rm -f "$work"/a/*.png "$work"/b/*.png
pdftoppm -r 96 -png "$a" "$work/a/p" &
pdftoppm -r 96 -png "$b" "$work/b/p" &
wait
na=$(ls "$work/a" | wc -l); nb=$(ls "$work/b" | wc -l)
echo "{\"pages_native\": $na, \"pages_chromium\": $nb}"
for f in $(ls "$work/a" | sort -V); do
  echo "$f $("$bin" ssim "$work/a/$f" "$work/b/$f")"
done
