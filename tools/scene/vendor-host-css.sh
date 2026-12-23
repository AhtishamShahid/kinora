#!/usr/bin/env bash
# Vendors the compiled global CSS upstream's /pdf-maker page links (the Next.js build of the
# open-source app: Tailwind preflight, app globals, font faces, utilities, KaTeX), concatenated
# in the page's `entryCSSFiles` order, for presenton_scene::html::deck_document. The deck
# document inlines it in one <style>, so stylesheet-relative URLs (KaTeX's ../media/) are
# rewritten to the absolute /_next/static/media/ path they resolve to on /pdf-maker.
#
# Usage: tools/scene/vendor-host-css.sh <upstream>/servers/nextjs/.next-build
set -euo pipefail
build=${1:?next build dir}
manifest="$build/server/app/(export)/pdf-maker/page_client-reference-manifest.js"
out=crates/presenton-scene/src/html/assets/pdf-maker-host.css.gz
files=$(python3 - "$manifest" <<'P'
import json, re, sys
s = open(sys.argv[1]).read()
m = re.search(r'"\[project\]/app/\(export\)/pdf-maker/page":(\[[^\]]*\])', s)
print(" ".join(e["path"] for e in json.loads(m.group(1))))
P
)
( for f in $files; do sed 's#url(\.\./media/#url(/_next/static/media/#g' "$build/$f"; echo; done ) | gzip -9n > "$out"
echo "$out: $files ($(wc -c < "$out") bytes)"
