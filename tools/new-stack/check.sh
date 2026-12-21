#!/usr/bin/env bash
# Run contract scenarios against the Rust server and compare with the goldens
# recorded from the old stack (goldens/contract).
#
# Usage: tools/new-stack/check.sh [scenario-name...]
#   Names are file stems in parity/scenarios (e.g. 00-setup 20-admin-users).
#   Default: the scenarios listed in tools/new-stack/passing.txt.
#   KEEP=1 leaves the server running and the work dir in place.
#   SAVE_OUT=<dir> copies the recorded snapshots there.
#   TEMPLATES_DIR: the upstream checkout's templates/ (bundled default
#   templates); required by template scenarios.
#   PORT defaults to 5001, the port the goldens were recorded on (it shows up
#   in absolute URLs such as template preview links).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$ROOT"
PORT=${PORT:-5001}
[ -d "${TEMPLATES_DIR:-}" ] || { echo "TEMPLATES_DIR must point at the upstream templates/ directory" >&2; exit 2; }
WD=$(mktemp -d "${TMPDIR:-/tmp}/presenton-check.XXXXXX")
names=("$@")
[ ${#names[@]} -eq 0 ] && mapfile -t names < <(grep -v '^\s*#' tools/new-stack/passing.txt | grep -v '^\s*$')

cargo build -q -p presenton-server -p parity-harness -p parity-mock-llm
mkdir -p "$WD/appdata" "$WD/tmp" "$WD/out" "$WD/expected" "$WD/rec"

./target/debug/parity-mock-llm --addr 127.0.0.1:11999 --record-dir "$WD/rec" \
  --script parity/mock/llm-script.json --ext parity/mock/ext-routes.json >"$WD/mock.log" 2>&1 &
MOCK_PID=$!
APP_DATA_DIRECTORY="$WD/appdata" TEMP_DIRECTORY="$WD/tmp" PRESENTON_LISTEN="127.0.0.1:$PORT" \
  PRESENTON_TEMPLATES_DIR="$TEMPLATES_DIR" \
  ./target/debug/presenton >"$WD/server.log" 2>&1 &
SERVER_PID=$!
cleanup() {
  if [ "${KEEP:-0}" != 1 ]; then
    kill "$SERVER_PID" "$MOCK_PID" 2>/dev/null || true
    rm -rf "$WD"
  else
    echo "kept: $WD (server pid $SERVER_PID, mock pid $MOCK_PID)"
  fi
}
trap cleanup EXIT
for _ in $(seq 100); do curl -sf -o /dev/null "http://127.0.0.1:$PORT/api/v1/auth/status" && break; sleep 0.1; done

files=()
for n in "${names[@]}"; do
  files+=("parity/scenarios/$n.json")
  # An approved deviation can replace a golden with goldens/new-stack/<name>.json
  # (listed as `override` in parity/deviations.toml).
  if [ -f "goldens/new-stack/$n.json" ]; then cp "goldens/new-stack/$n.json" "$WD/expected/"
  else cp "goldens/contract/$n.json" "$WD/expected/"; fi
done
status=0
./target/debug/parity-harness run --base "http://127.0.0.1:$PORT" --scenarios "${files[@]}" --out "$WD/out" \
  --var PASSWORD=admin-password-1 --var MOCK_LLM=http://127.0.0.1:11999/v1 --var MOCK=http://127.0.0.1:11999 \
  --var FIXTURES="$ROOT/parity/fixtures" --var APPDATA="$WD/appdata" --var TMPDIR="$WD/tmp" \
  --redact APPDATA="$WD/appdata" --redact TMPDIR="$WD/tmp" --redact WORKDIR="$WD" \
  --redact FIXTURES="$ROOT/parity/fixtures" || status=$?
./target/debug/parity-harness diff "$WD/expected" "$WD/out" || status=1
[ -n "${SAVE_OUT:-}" ] && { mkdir -p "$SAVE_OUT"; cp "$WD"/out/*.json "$SAVE_OUT"/; }
[ "$status" = 0 ] && echo "PASS: ${names[*]}"
exit $status
