#!/usr/bin/env bash
# Boot the complete upstream stack the way start.js + the Dockerfile do, fully offline:
#   nginx (upstream nginx.conf, adapted paths) :$PORT
#     /            -> Next.js standalone :3000
#     /api/v1,v2   -> FastAPI :8000      /mcp -> MCP server :8001
#   + parity mock LLM / third-party mock :11999 (see shim/sitecustomize.py)
#
# Usage: start-full.sh <upstream-checkout> <venv-python> <next-standalone-dir> <workdir> [port]
#   <upstream-checkout> must contain presentation-export/ (scripts/sync-presentation-export.cjs)
#   and document-extraction-liteparse/ (npm ci of the root package.json + liteparse_runner.mjs).
#   <next-standalone-dir>: .next-build/standalone with .next-build/static copied in.
# Env: MOCK_LLM_SCRIPT, MOCK_EXT_ROUTES, CHROMIUM (default /opt/pw-browsers/chromium),
#   MEM0_ENABLED (default false; tools/memory/record.sh turns it on).
# Stop with: stop.sh <workdir>
set -euo pipefail
UP=$(realpath "$1"); PY=$2; NEXT=$(realpath "$3"); WD=$(realpath -m "$4"); PORT=${5:-5001}
MOCK=11999
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/../.." && pwd)
CHROMIUM=${CHROMIUM:-/opt/pw-browsers/chromium}
for p in 3000 8000 8001 $MOCK $PORT; do
  if curl -s -o /dev/null "http://127.0.0.1:$p/"; then echo "port $p busy" >&2; exit 1; fi
done
rm -rf "$WD"; mkdir -p "$WD"/{appdata,tmp,rec,nginx}
for d in exports images uploads fonts templates pptx-to-html pptx-to-json; do mkdir -p "$WD/appdata/$d"; done

cargo build -q --manifest-path "$ROOT/Cargo.toml" -p parity-mock-llm
# svc <name> <cmd...>: run in its own session; the pid file holds the session leader.
svc() { local name=$1; shift; setsid sh -c 'echo $$ > "$0"; exec "$@"' "$WD/$name.pid" "$@" \
          </dev/null > "$WD/$name.log" 2>&1 & }
svc mock "$ROOT/target/debug/parity-mock-llm" --addr "127.0.0.1:$MOCK" --record-dir "$WD/rec" \
  ${MOCK_LLM_SCRIPT:+--script "$MOCK_LLM_SCRIPT"} ${MOCK_EXT_ROUTES:+--ext "$MOCK_EXT_ROUTES"}

export APP_DATA_DIRECTORY="$WD/appdata" TEMP_DIRECTORY="$WD/tmp" USER_CONFIG_PATH="$WD/appdata/userConfig.json" \
  MIGRATE_DATABASE_ON_STARTUP=true MEM0_ENABLED="${MEM0_ENABLED:-false}" SENTRY_DSN= \
  PRESENTON_COMMUNITY_ENABLED=true PRESENTON_COMMUNITY_API_URL="http://127.0.0.1:$MOCK/_ext/community" \
  EXPORT_PACKAGE_ROOT="$UP/presentation-export" PRESENTON_APP_ROOT="$UP" \
  PUPPETEER_EXECUTABLE_PATH="$CHROMIUM" NEXT_PUBLIC_URL="http://127.0.0.1:$PORT" \
  FAST_API_INTERNAL_URL="http://127.0.0.1:8000" NEXT_TELEMETRY_DISABLED=1 DISABLE_ANONYMOUS_TRACKING=true \
  TESSDATA_PREFIX="${TESSDATA_PREFIX:-/usr/share/tesseract-ocr/5/tessdata}" \
  PYTHONPATH="$HERE/shim${PYTHONPATH:+:$PYTHONPATH}" PARITY_EXT_BASE="http://127.0.0.1:$MOCK/_ext" \
  PARITY_EXT_HOSTS="api.pexels.com,pixabay.com,api.anthropic.com,openrouter.ai,api.presenton.ai,auth.openai.com,chatgpt.com,generativelanguage.googleapis.com,api.openai.com"

(cd "$UP/servers/fastapi" && svc api "$PY" server.py --port 8000 --reload false)
(cd "$UP/servers/fastapi" && svc mcp "$PY" mcp_server.py --port 8001)
(cd "$NEXT" && HOSTNAME=127.0.0.1 PORT=3000 NODE_ENV=production svc next node server.js)

# nginx: upstream config, with container paths mapped to this workdir.
sed -e 's/^user .*/user root;/' -e "s#^pid .*#pid $WD/nginx/nginx.pid;#" \
    -e "s#error_log /var/log/nginx/error.log#error_log $WD/nginx/error.log#" \
    -e "s#listen 80;#listen 127.0.0.1:$PORT;#" \
    -e "s#alias /app/servers/fastapi/static/#alias $UP/servers/fastapi/static/#" \
    -e "s#alias /app_data/#alias $WD/appdata/#" \
    "$UP/nginx.conf" > "$WD/nginx/nginx.conf"
# temp paths nginx would otherwise put under /var/lib/nginx
sed -i "s#^http {#http {\n  access_log $WD/nginx/access.log;\n  client_body_temp_path $WD/nginx/body;\n  proxy_temp_path $WD/nginx/proxy;\n  fastcgi_temp_path $WD/nginx/fcgi;\n  uwsgi_temp_path $WD/nginx/uwsgi;\n  scgi_temp_path $WD/nginx/scgi;#" "$WD/nginx/nginx.conf"
nginx -p "$WD/nginx" -c "$WD/nginx/nginx.conf" </dev/null >"$WD/nginx/start.log" 2>&1

for _ in $(seq 240); do
  if curl -sf -o /dev/null "http://127.0.0.1:$PORT/api/v1/auth/status" \
     && curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:3000/" | grep -qv 000; then
    echo "http://127.0.0.1:$PORT"; exit 0
  fi
  sleep 0.5
done
echo "stack failed to start; see $WD/*.log" >&2; exit 1
