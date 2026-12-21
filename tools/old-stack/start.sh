#!/usr/bin/env bash
# Boot a fresh, isolated instance of the upstream (Python) backend plus the mock LLM.
# Usage: start.sh <upstream-checkout> <venv-python> <workdir> [api-port] [mock-port]
# Prints the base URL on success. Stop with: stop.sh <workdir>
set -euo pipefail
UP=$(realpath "$1"); PY=$2; WD=$(realpath -m "$3"); PORT=${4:-8765}; MOCK=${5:-11999}
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/../.." && pwd)
rm -rf "$WD"; mkdir -p "$WD"/{appdata,tmp,rec}
cargo build -q --manifest-path "$ROOT/Cargo.toml" -p parity-mock-llm
nohup "$ROOT/target/debug/parity-mock-llm" --addr "127.0.0.1:$MOCK" --record-dir "$WD/rec" \
  ${MOCK_LLM_SCRIPT:+--script "$MOCK_LLM_SCRIPT"} > "$WD/mock.log" 2>&1 & echo $! > "$WD/mock.pid"
cd "$UP/servers/fastapi"
APP_DATA_DIRECTORY="$WD/appdata" TEMP_DIRECTORY="$WD/tmp" USER_CONFIG_PATH="$WD/appdata/userConfig.json" \
MIGRATE_DATABASE_ON_STARTUP=true MEM0_ENABLED=false PRESENTON_COMMUNITY_ENABLED=false \
SENTRY_DSN= nohup "$PY" server.py --port "$PORT" > "$WD/api.log" 2>&1 & echo $! > "$WD/api.pid"
for _ in $(seq 120); do
  curl -sf -o /dev/null "http://127.0.0.1:$PORT/api/v1/auth/status" && { echo "http://127.0.0.1:$PORT"; exit 0; }
  sleep 0.5
done
echo "backend failed to start; see $WD/api.log" >&2; exit 1
