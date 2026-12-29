#!/bin/bash
# run.sh BIN FILTER [N]: one ignored probe under limits, prints the interesting lines and exit code
cd /tmp/claude-0/s/791557286697/scratchpad/val/smart/crates/kinora-server
export N=$3; [ -z "$N" ] && unset N
out=$( (ulimit -v 4000000; ulimit -c 0; timeout ${T:-30} ../../../out-smart/bin/$1 --ignored --exact --nocapture --test-threads=1 "$2") 2>&1); rc=$?
echo "## $1 $2 N=${N:-default} rc=$rc"; echo "$out" | grep -vE "^running|^test |^$|RUST_BACKTRACE|^test result|^failures|^    " | cut -c1-260 | head -6
