#!/bin/bash
# run.sh op file [timeout] : one probe under limits
O=$(dirname "$0"); export TMPDIR=$O/tmp
echo "### $1 $2"
( ulimit -v ${MEM:-4000000}; ulimit -c 0; OP=$1 FILE=$O/in/$2 timeout ${3:-30} $O/probe --ignored --nocapture probe 2>&1; echo "exit $?" ) | grep -v "^$\|^running\|RUST_BACKTRACE\|test result\|test probe\|^failures\|^----" | cut -c1-330
