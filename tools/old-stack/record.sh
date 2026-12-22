#!/usr/bin/env bash
# Record contract goldens from a fresh full upstream stack (see start-full.sh).
#
# Usage: record.sh <upstream> <venv-python> <next-rt> <workdir> [out=goldens/contract] [scenario...]
#   With no scenario arguments every parity/scenarios/*.json runs, in order.
#   KEEP=1 leaves the stack running afterwards (for iterating on one scenario).
set -euo pipefail
UP=$1; PY=$2; NEXT=$3; WD=$(realpath -m "$4"); OUT=${5:-goldens/contract}; shift 5 2>/dev/null || shift $#
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/../.." && pwd)
cd "$ROOT"
scenarios=("$@"); [ ${#scenarios[@]} -eq 0 ] && scenarios=(parity/scenarios)

"$HERE/stop.sh" "$WD" || true
BASE=$(MOCK_EXT_ROUTES="$ROOT/parity/mock/ext-routes.json" MOCK_LLM_SCRIPT="$ROOT/parity/mock/llm-script.json" \
       "$HERE/start-full.sh" "$UP" "$PY" "$NEXT" "$WD")
trap '[ "${KEEP:-0}" = 1 ] || "$HERE/stop.sh" "$WD"' EXIT

cargo build -q -p parity-harness
mkdir -p "$OUT"
status=0
"$ROOT/target/debug/parity-harness" run --base "$BASE" --scenarios "${scenarios[@]}" --out "$OUT" \
  --var PASSWORD=admin-password-1 --var MOCK_LLM=http://127.0.0.1:11999/v1 --var MOCK=http://127.0.0.1:11999 \
  --var FIXTURES="$ROOT/parity/fixtures" --var APPDATA="$WD/appdata" --var TMPDIR="$WD/tmp" \
  --redact APPDATA="$WD/appdata" --redact TMPDIR="$WD/tmp" --redact WORKDIR="$WD" \
  --redact FIXTURES="$ROOT/parity/fixtures" --redact UPSTREAM="$(realpath "$UP")" --rec-dir "$WD/rec" || status=$?

# Outbound traffic the old stack produced, normalised the same way as snapshots,
# and which scenario made which requests (line ranges, see parity-harness req-diff).
[ -f "$WD/rec/marks.jsonl" ] && cp "$WD/rec/marks.jsonl" "$OUT/request-marks.jsonl"
for f in requests ext-requests; do
  [ -f "$WD/rec/$f.jsonl" ] || continue
  sed -e "s#$WD/appdata#<APPDATA>#g" -e "s#$WD/tmp#<TMPDIR>#g" -e "s#$WD#<WORKDIR>#g" \
      "$WD/rec/$f.jsonl" > "$OUT/$( [ $f = requests ] && echo llm-requests || echo ext-requests ).jsonl"
done
exit $status
