#!/usr/bin/env bash
# Stop an instance started by start.sh.
WD=$1
for p in api mock; do [ -f "$WD/$p.pid" ] && kill "$(cat "$WD/$p.pid")" 2>/dev/null; rm -f "$WD/$p.pid"; done
exit 0
