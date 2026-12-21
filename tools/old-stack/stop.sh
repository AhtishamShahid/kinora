#!/usr/bin/env bash
# Stop an instance started by start.sh or start-full.sh. Every service runs in its own
# session (setsid), so the whole process group is signalled: Next.js and uvicorn fork.
WD=$1
pids=()
for p in api mcp next mock; do
  [ -f "$WD/$p.pid" ] || continue
  pid=$(cat "$WD/$p.pid"); rm -f "$WD/$p.pid"
  kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null
  pids+=("$pid")
done
[ -f "$WD/nginx/nginx.pid" ] && nginx -p "$WD/nginx" -c "$WD/nginx/nginx.conf" -s stop 2>/dev/null
for _ in $(seq 20); do
  alive=0; for pid in "${pids[@]}"; do kill -0 -- "-$pid" 2>/dev/null && alive=1; done
  [ $alive = 0 ] && exit 0; sleep 0.25
done
for pid in "${pids[@]}"; do kill -KILL -- "-$pid" 2>/dev/null; done
exit 0
