#!/usr/bin/env bash
# Starts the release build, checks that its server is up and closed to strangers, and ends it.
# Without a screen: xvfb-run -a dbus-run-session bash smoke.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
app=$root/target/release/presenton-desktop
case $(uname -s) in
  Linux) data=${XDG_CONFIG_HOME:-$HOME/.config} ;;
  Darwin) data="$HOME/Library/Application Support" ;;
  *) data=$APPDATA ;;
esac
port_file="$data/Presenton Open Source/desktop-port"
"$app" &
pid=$!
trap 'kill $pid 2>/dev/null || true' EXIT

status() { curl -s -o /dev/null -w '%{http_code}' "$@" "http://127.0.0.1:$(cat "$port_file")/api/v1/auth/status" || true; }
for _ in $(seq 120); do
  if [ -s "$port_file" ] && [ "$(status)" = 401 ]; then
    [ "$(status -H 'Origin: https://example.com')" = 403 ]
    [ "$(status -H 'Host: example.com')" = 403 ]
    kill $pid
    wait $pid || true
    echo "the app is up, refuses strangers and ends"
    exit 0
  fi
  kill -0 $pid
  sleep 1
done
echo "no answer" >&2
exit 1
