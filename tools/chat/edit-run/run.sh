#!/usr/bin/env bash
# Replay the chat edit-tool turns of turns.json on one stack, inside a private
# network namespace, starting from the deck snapshot made by
# tools/chat/fixture-run/old_setup.py (see fixture-run/run_rust.sh).
# Usage: run.sh old|rust <out-dir>
#   CHAT_FX_SNAPSHOT  oldwd snapshot (appdata/ + tmp/)
#   CHAT_FX_UPSTREAM  upstream checkout; CHAT_FX_PY venv python (old stack)
set -euo pipefail
if [ "${CHAT_FX_NETNS:-0}" != 1 ]; then
  exec unshare -n env CHAT_FX_NETNS=1 bash -c 'ip link set lo up && exec bash "$0" "$@"' "$0" "$@"
fi
STACK=$1; OUT=$(realpath -m "$2")
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/../../.." && pwd)
SNAP=${CHAT_FX_SNAPSHOT:?}; UP=${CHAT_FX_UPSTREAM:?}
rm -rf "$OUT"; mkdir -p "$OUT"; cp -r "$SNAP/appdata" "$SNAP/tmp" "$OUT/"; mkdir -p "$OUT/rec"
"$ROOT/target/debug/parity-mock-llm" --addr 127.0.0.1:12999 --record-dir "$OUT/rec" \
  --script "$HERE/script.json" --ext "$ROOT/parity/mock/ext-routes.json" >"$OUT/mock.log" 2>&1 &
PIDS=$!
if [ "$STACK" = old ]; then
  PORT=8765
  (cd "$UP/servers/fastapi" && APP_DATA_DIRECTORY="$OUT/appdata" TEMP_DIRECTORY="$OUT/tmp" \
    USER_CONFIG_PATH="$OUT/appdata/userConfig.json" MIGRATE_DATABASE_ON_STARTUP=true MEM0_ENABLED=false \
    PRESENTON_COMMUNITY_ENABLED=false PYTHONPATH="$ROOT/tools/old-stack/shim" \
    PARITY_EXT_BASE="http://127.0.0.1:12999/_ext" \
    PARITY_EXT_HOSTS="api.pexels.com,pixabay.com,api.anthropic.com,openrouter.ai,api.presenton.ai,auth.openai.com,chatgpt.com,generativelanguage.googleapis.com,api.openai.com" \
    SENTRY_DSN= DISABLE_AUTH=true exec "${CHAT_FX_PY:?}" server.py --port $PORT) >"$OUT/server.log" 2>&1 &
else
  PORT=5097
  DISABLE_AUTH=true APP_DATA_DIRECTORY="$OUT/appdata" TEMP_DIRECTORY="$OUT/tmp" PRESENTON_LISTEN="127.0.0.1:$PORT" \
    USER_CONFIG_PATH="$OUT/appdata/userConfig.json" DISABLE_ANONYMOUS_TRACKING=true \
    NEXT_PUBLIC_URL="http://127.0.0.1:$PORT" PRESENTON_TEMPLATES_DIR="$UP/templates" \
    PRESENTON_STATIC_DIR="$UP/servers/fastapi/static" \
    PRESENTON_ICON_STORE="$ROOT/crates/presenton-server/data/icons/icons-vectorstore.bin" \
    PRESENTON_FASTEMBED_ICON_CACHE_DIR="$UP/servers/fastapi/fastembed_cache" PARITY_EXT_BASE="http://127.0.0.1:12999/_ext" \
    "$ROOT/target/debug/presenton" >"$OUT/server.log" 2>&1 &
fi
PIDS="$PIDS $!"
trap 'kill $PIDS 2>/dev/null || true' EXIT
for _ in $(seq 240); do curl -sf -o /dev/null "http://127.0.0.1:$PORT/api/v1/auth/status" && break; sleep 0.25; done
python3 "$HERE/drive.py" "http://127.0.0.1:$PORT" "$OUT" "$HERE/turns.json" >"$OUT/out.json"
