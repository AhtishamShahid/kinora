#!/usr/bin/env bash
# One-time preparation of an upstream checkout (pinned in /UPSTREAM) for start-full.sh,
# mirroring the Dockerfile's build stages without Docker:
#   1. Python venv with the FastAPI deps        -> <venv>
#   2. Next.js production build (standalone)    -> <out>/next-rt
#   3. export-core runtime                      -> <upstream>/presentation-export
#   4. LiteParse runtime (+ runner)             -> <out>/liteparse, linked into <upstream>
#
# Usage: prepare-upstream.sh <upstream-checkout> <venv-dir> <out-dir>
# Needs: python3.11, node 22, npm (npx installs npm 11.16 as the Dockerfile does), uv or pip.
set -euo pipefail
UP=$(realpath "$1"); VENV=$(realpath -m "$2"); OUT=$(realpath -m "$3")
mkdir -p "$OUT"

if [ ! -x "$VENV/bin/python" ]; then
  python3.11 -m venv "$VENV"
  (cd "$UP/servers/fastapi" && uv export --frozen --no-dev --no-emit-project -o "$OUT/requirements.txt" 2>/dev/null) \
    || (cd "$UP/servers/fastapi" && "$VENV/bin/pip" install -q uv && "$VENV/bin/uv" export --frozen --no-dev --no-emit-project -o "$OUT/requirements.txt")
  "$VENV/bin/pip" install -q -r "$OUT/requirements.txt"
  "$VENV/bin/python" -m spacy download en_core_web_sm >/dev/null 2>&1 || true
fi

if [ ! -f "$OUT/next-rt/server.js" ]; then
  (cd "$UP/servers/nextjs" && npx -y npm@11.16.0 ci --ignore-scripts && NEXT_TELEMETRY_DISABLED=1 npx next build)
  rm -rf "$OUT/next-rt"
  cp -a "$UP/servers/nextjs/.next-build/standalone" "$OUT/next-rt"
  # The Dockerfile copies standalone/ and public/; the client bundles live in static/.
  cp -a "$UP/servers/nextjs/.next-build/static" "$OUT/next-rt/.next-build/static"
fi

if [ ! -f "$UP/presentation-export/node_modules/@presenton/export-core/dist/index.js" ]; then
  (cd "$UP" && PUPPETEER_SKIP_DOWNLOAD=true node scripts/sync-presentation-export.cjs --force)
fi

if [ ! -d "$OUT/liteparse/node_modules/@llamaindex/liteparse" ]; then
  mkdir -p "$OUT/liteparse"
  cp "$UP/package.json" "$UP/package-lock.json" "$OUT/liteparse/"
  (cd "$OUT/liteparse" && npm ci --omit=dev)
fi
cp "$UP/electron/resources/document-extraction/liteparse_runner.mjs" "$OUT/liteparse/"
# Paths the backend searches (services/liteparse_service.py): the runner and its node_modules.
mkdir -p "$UP/resources/document-extraction"
ln -sfn "$OUT/liteparse/liteparse_runner.mjs" "$UP/resources/document-extraction/liteparse_runner.mjs"
ln -sfn "$OUT/liteparse" "$UP/document-extraction-liteparse"
echo "ready: start-full.sh $UP $VENV/bin/python $OUT/next-rt <workdir>"
