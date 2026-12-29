#!/bin/sh
# Container entrypoint (run by tini). Started as root (the default), it hands
# the data directories to the unprivileged `kinora` user once (volumes
# written by the old root-only image keep working) and drops privileges,
# keeping only the right to bind port 80. Started with `--user`, it runs the
# command as given. KINORA_RUN_AS_ROOT=true keeps root.
set -eu
if [ "$(id -u)" = 0 ] && [ "${KINORA_RUN_AS_ROOT:-false}" != true ]; then
  uid=$(id -u kinora)
  for dir in "${APP_DATA_DIRECTORY:-/app_data}" "${TEMP_DIRECTORY:-/tmp/kinora}"; do
    mkdir -p "$dir"
    if [ "$(stat -c %u "$dir")" != "$uid" ] || [ -n "$(find "$dir" -mindepth 1 ! -user kinora -print -quit 2>/dev/null)" ]; then
      chown -R kinora:kinora "$dir"
    fi
  done
  caps=""
  if setpriv --inh-caps=+net_bind_service --ambient-caps=+net_bind_service true 2>/dev/null; then
    caps="--inh-caps=+net_bind_service --ambient-caps=+net_bind_service"
  fi
  # shellcheck disable=SC2086
  exec setpriv --reuid=kinora --regid=kinora --init-groups $caps "$@"
fi
exec "$@"
