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
#   SINGLE_USER=1 runs the single-user (DISABLE_AUTH, desktop) suite instead:
#   parity/scenarios-single-user against goldens/single-user.
#   MEMORY=1 runs the mem0 suite instead: the scenarios of tools/memory/env.sh
#   with memory on, against goldens/memory (needs MEM0_FASTEMBED_CACHE and
#   MEM0_SPACY_SITE_PACKAGES, see that file).
#   PORT defaults to 5001, the port the goldens were recorded on (it shows up
#   in absolute URLs such as template preview links).
#   Each run gets a private network namespace (its own 127.0.0.1), so runs in
#   parallel can all use the recorded ports; NO_NETNS=1 disables this.
#   DOCKER_IMAGE=<image> runs the server from that container image instead of
#   target/debug (host network, so no private namespace: ports must be free;
#   the work dir is mounted at the same path). The image's own templates,
#   static assets, icon model, fonts and chrome-headless-shell are used;
#   TEMPLATES_DIR is still needed for the static-asset redaction paths.
#   As in the recordings (no start.js), userConfig.json is not seeded from the env.
#   Besides the snapshots, the LLM and third-party requests each scenario made
#   are diffed against the golden recordings (see tools/new-stack/README.md).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
cd "$ROOT"
PORT=${PORT:-5001}
[ -d "${TEMPLATES_DIR:-}" ] || { echo "TEMPLATES_DIR must point at the upstream templates/ directory" >&2; exit 2; }
if [ "${PRESENTON_CHECK_NETNS:-0}" != 1 ]; then
  build=(-p parity-harness -p parity-mock-llm)
  [ -n "${DOCKER_IMAGE:-}" ] || build+=(-p presenton-server)
  cargo build -q "${build[@]}"
  if [ "${NO_NETNS:-0}" != 1 ] && [ -z "${DOCKER_IMAGE:-}" ] && unshare -n true 2>/dev/null; then
    exec unshare -n env PRESENTON_CHECK_NETNS=1 bash -c 'ip link set lo up && exec bash "$0" "$@"' "$0" "$@"
  fi
fi
UPSTREAM=$(cd "$TEMPLATES_DIR/.." && pwd)  # bundled static assets: $UPSTREAM/servers/fastapi/static
WD=$(mktemp -d "${TMPDIR:-/tmp}/presenton-check.XXXXXX")
SCENARIOS=parity/scenarios GOLDENS=goldens/contract PASSING=tools/new-stack/passing.txt
if [ "${SINGLE_USER:-0}" = 1 ]; then
  SCENARIOS=parity/scenarios-single-user GOLDENS=goldens/single-user PASSING=tools/new-stack/passing-single-user.txt
  export DISABLE_AUTH=true
fi
names=("$@")
if [ "${MEMORY:-0}" = 1 ]; then
  # shellcheck source=../memory/env.sh
  . tools/memory/env.sh
  GOLDENS=goldens/memory
  [ ${#names[@]} -eq 0 ] && names=("${MEMORY_SCENARIOS[@]}")
fi
[ ${#names[@]} -eq 0 ] && mapfile -t names < <(grep -v '^\s*#' "$PASSING" | grep -v '^\s*$')

mkdir -p "$WD/appdata" "$WD/tmp" "$WD/out" "$WD/expected" "$WD/rec"
for d in exports images uploads fonts templates pptx-to-html pptx-to-json; do mkdir -p "$WD/appdata/$d"; done

./target/debug/parity-mock-llm --addr 127.0.0.1:11999 --record-dir "$WD/rec" \
  --script parity/mock/llm-script.json --ext parity/mock/ext-routes.json >"$WD/mock.log" 2>&1 &
MOCK_PID=$!
# Same environment as tools/old-stack/start-full.sh.
SERVER_ENV=(APP_DATA_DIRECTORY="$WD/appdata" TEMP_DIRECTORY="$WD/tmp" PRESENTON_LISTEN="127.0.0.1:$PORT"
  USER_CONFIG_PATH="$WD/appdata/userConfig.json" DISABLE_ANONYMOUS_TRACKING=true MEM0_ENABLED="${MEM0_ENABLED:-false}"
  PRESENTON_COMMUNITY_ENABLED=true PRESENTON_COMMUNITY_API_URL="http://127.0.0.1:11999/_ext/community"
  NEXT_PUBLIC_URL="http://127.0.0.1:$PORT"
  PARITY_EXT_BASE="http://127.0.0.1:11999/_ext"
  PARITY_EXT_HOSTS="api.pexels.com,pixabay.com,api.anthropic.com,openrouter.ai,api.presenton.ai,auth.openai.com,chatgpt.com,generativelanguage.googleapis.com,api.openai.com,api.github.com")
[ -n "${DISABLE_AUTH:-}" ] && SERVER_ENV+=(DISABLE_AUTH="$DISABLE_AUTH")
for v in MEM0_FASTEMBED_CACHE MEM0_SPACY_SITE_PACKAGES FASTEMBED_CACHE_PATH PRESENTON_SPACY_MODEL_DIR MEM0_SPACY_MODEL; do
  [ -n "${!v:-}" ] && SERVER_ENV+=("$v=${!v}")
done
if [ -n "${DOCKER_IMAGE:-}" ]; then
  denv=(); for e in "${SERVER_ENV[@]}"; do denv+=(-e "$e"); done
  chmod 755 "$WD"  # the image's unprivileged user must reach the mounted app data
  docker run --rm --name "presenton-check-$$" --network host -v "$WD:$WD" -v "$ROOT/parity/fixtures:$ROOT/parity/fixtures:ro" \
    -e PRESENTON_USER_CONFIG_FROM_ENV=false "${denv[@]}" "$DOCKER_IMAGE" >"$WD/server.log" 2>&1 &
else
  env "${SERVER_ENV[@]}" \
    PRESENTON_TEMPLATES_DIR="$TEMPLATES_DIR" PRESENTON_STATIC_DIR="$UPSTREAM/servers/fastapi/static" \
    PRESENTON_ICON_STORE="$ROOT/crates/presenton-server/data/icons/icons-vectorstore.bin" \
    PRESENTON_FASTEMBED_ICON_CACHE_DIR="$UPSTREAM/servers/fastapi/fastembed_cache" \
    PUPPETEER_EXECUTABLE_PATH="${PUPPETEER_EXECUTABLE_PATH:-/opt/pw-browsers/chromium}" \
    ./target/debug/presenton >"$WD/server.log" 2>&1 &
fi
SERVER_PID=$!
cleanup() {
  if [ "${KEEP:-0}" != 1 ]; then
    [ -n "${DOCKER_IMAGE:-}" ] && docker stop -t 5 "presenton-check-$$" >/dev/null 2>&1
    kill "$SERVER_PID" "$MOCK_PID" 2>/dev/null || true
    # The container's files belong to its own user: let a container delete them.
    [ -n "${DOCKER_IMAGE:-}" ] && docker run --rm --user 0 --entrypoint find -v "$WD:$WD" "$DOCKER_IMAGE" "$WD" -mindepth 1 -delete
    rm -rf "$WD"
  else
    echo "kept: $WD (server pid $SERVER_PID, mock pid $MOCK_PID)"
  fi
}
trap cleanup EXIT
for _ in $(seq 300); do curl -sf -o /dev/null "http://127.0.0.1:$PORT/api/v1/auth/status" && break; sleep 0.1; done

files=()
for n in "${names[@]}"; do
  files+=("$SCENARIOS/$n.json")
  # An approved deviation can replace a golden with goldens/new-stack/<name>.json
  # (listed as `override` in parity/deviations.toml).
  if [ -f "goldens/new-stack/$n.json" ]; then cp "goldens/new-stack/$n.json" "$WD/expected/"
  else cp "$GOLDENS/$n.json" "$WD/expected/"; fi
done
status=0
./target/debug/parity-harness run --base "http://127.0.0.1:$PORT" --scenarios "${files[@]}" --out "$WD/out" \
  --var PASSWORD=admin-password-1 --var MOCK_LLM=http://127.0.0.1:11999/v1 --var MOCK=http://127.0.0.1:11999 \
  --var FIXTURES="$ROOT/parity/fixtures" --var APPDATA="$WD/appdata" --var TMPDIR="$WD/tmp" \
  --redact APPDATA="$WD/appdata" --redact TMPDIR="$WD/tmp" --redact WORKDIR="$WD" \
  --redact FIXTURES="$ROOT/parity/fixtures" --rec-dir "$WD/rec" || status=$?
./target/debug/parity-harness diff "$WD/expected" "$WD/out" || status=1
# Outbound LLM/third-party requests, per scenario, against the golden recordings.
./target/debug/parity-harness req-diff --golden "$GOLDENS" --actual "$WD/rec" \
  --redact APPDATA="$WD/appdata" --redact TMPDIR="$WD/tmp" --redact WORKDIR="$WD" "${names[@]}" || status=1
[ -n "${SAVE_OUT:-}" ] && { mkdir -p "$SAVE_OUT"; cp "$WD"/out/*.json "$SAVE_OUT"/; }
[ "$status" = 0 ] && echo "PASS: ${names[*]}"
exit $status
