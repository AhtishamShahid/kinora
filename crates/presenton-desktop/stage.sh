#!/usr/bin/env bash
# Collects the files every build of the desktop app contains into target/desktop-resources.
#
#   stage.sh <upstream checkout> <converted icon model> <fonts> [<web UI>]
#
# <fonts> is the font directory of a Debian or Ubuntu system with the fonts of the Dockerfile
# (/usr/share/fonts); the files are the same on every system. <web UI> is what
# `npm run build` in ui/ made.
set -euo pipefail
upstream=$1 model=$2 fonts=$3 ui=${4:-}
root=$(cd "$(dirname "$0")/../.." && pwd)
out=$root/target/desktop-resources

rm -rf "$out"
mkdir -p "$out/fonts/licenses" "$out/icon-model" "$out/ui"
cp -R "$upstream/templates" "$out/templates"
cp -R "$upstream/servers/fastapi/static" "$out/static"
cp "$root/crates/presenton-server/data/icons/icons-vectorstore.bin" "$out/"
cp "$model"/* "$out/icon-model/"
cp "$root/LICENSE" "$root/NOTICE" "$out/"
if [ -n "$ui" ]; then
  cp -R "$ui/." "$out/ui/"
  # Compressed copies save nothing on the way to a window on the same computer.
  find "$out/ui" -type f \( -name '*.br' -o -name '*.gz' \) -delete
fi
cp -R "$upstream/servers/nextjs/public" "$out/public"
while read -r file; do rm "$out/public/$file"; done < "$root/ui/public-unused.txt"

# The renderer's fallback chain (crates/presenton-scene/src/layout/font.rs), as in the Dockerfile.
find "$fonts" -type f \( \
    -name 'Liberation*.ttf' ! -name 'LiberationSansNarrow*' \
    -o -name DejaVuSans.ttf -o -name DejaVuSans-Bold.ttf \
    -o -name DejaVuSansMono.ttf -o -name DejaVuSansMono-Bold.ttf \
    -o -name DejaVuSerif.ttf -o -name DejaVuSerif-Bold.ttf \
    -o -name 'Inter-*.otf' \
    -o -name 'Carlito-*.ttf' -o -name 'Caladea-*.ttf' \
    -o -name wqy-zenhei.ttc -o -name unifont.otf \
    -o -name FreeSans.ttf -o -name FreeSerif.ttf -o -name Loma.otf \
    -o -name NotoColorEmoji.ttf \) -exec cp {} "$out/fonts/" \;
for package in liberation dejavu-core inter crosextra-carlito crosextra-caladea wqy-zenhei unifont \
  freefont-ttf tlwg-loma-otf noto-color-emoji; do
  cp "$fonts/../doc/fonts-$package/copyright" "$out/fonts/licenses/$package.txt"
done
du -sm "$out"/*
