#!/usr/bin/env bash
# Record the mem0 parity goldens (goldens/memory) from the old stack with
# MEM0_ENABLED=true, offline (see tools/memory/env.sh).
#
# Usage: MEM0_FASTEMBED_CACHE=<cache> record.sh <upstream> <venv-python> <next-rt> <workdir> [out=goldens/memory]
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/../.." && pwd)
# shellcheck source=env.sh
. "$HERE/env.sh"
OUT=${5:-goldens/memory}
files=(); for n in "${MEMORY_SCENARIOS[@]}"; do files+=("$ROOT/parity/scenarios/$n.json"); done
exec "$ROOT/tools/old-stack/record.sh" "$1" "$2" "$3" "$4" "$OUT" "${files[@]}"
