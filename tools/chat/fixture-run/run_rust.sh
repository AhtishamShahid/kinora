#!/usr/bin/env bash
# Verify scenario 56-chat chat steps without the generation/documents routes:
# 1. tools/old-stack/start.sh (mock on 12999, OLD_STACK_ENV=DISABLE_AUTH=true) into $CHAT_FX_WORK/oldwd,
#    run old_setup.py (upload + generate + smart deck), stop it, copy oldwd to oldwd-snapshot;
# 2. run_rust.sh replays the chat steps on the Rust server; 3. compare.py diffs responses
#    and LLM requests against goldens/contract (56-chat steps, llm-requests lines 112-117, 120-121).
# Run the chat steps of 56-chat against the Rust server on a deck made by the old stack.
set -euo pipefail
ROOT=/home/user/presenton-rs; T=${CHAT_FX_WORK:-/tmp/chat-fx}
WD=$T/rustwd; rm -rf $WD; cp -r $T/oldwd-snapshot $WD; rm -rf $WD/rec; mkdir -p $WD/rec
UP=$T/src
cd $ROOT
cargo build -q -p presenton-server -p parity-mock-llm
./target/debug/parity-mock-llm --addr 127.0.0.1:12999 --record-dir "$WD/rec" \
  --script parity/mock/llm-script.json --ext parity/mock/ext-routes.json >"$WD/mock.log" 2>&1 &
MOCK_PID=$!
DISABLE_AUTH=true APP_DATA_DIRECTORY="$WD/appdata" TEMP_DIRECTORY="$WD/tmp" PRESENTON_LISTEN="127.0.0.1:5097" \
  USER_CONFIG_PATH="$WD/appdata/userConfig.json" DISABLE_ANONYMOUS_TRACKING=true \
  NEXT_PUBLIC_URL="http://127.0.0.1:5097" PRESENTON_TEMPLATES_DIR="$UP/templates" PRESENTON_STATIC_DIR="$UP/servers/fastapi/static" \
  PARITY_EXT_BASE="http://127.0.0.1:12999/_ext" \
  ./target/debug/presenton >"$WD/server.log" 2>&1 &
SERVER_PID=$!
trap 'kill $SERVER_PID $MOCK_PID 2>/dev/null || true' EXIT
for _ in $(seq 100); do curl -sf -o /dev/null "http://127.0.0.1:5097/api/v1/auth/status" && break; sleep 0.1; done
python3 $T/chatfx/drive.py http://127.0.0.1:5097 $WD > $T/chatfx/out.json
