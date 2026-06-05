#!/bin/sh

set -eu

HELPER=/test/tsc_probe

echo "========================================"
echo "DHYVE TEST LAYER: tsc-zero-delta"
echo "========================================"
echo "pid=$$"
echo "helper=$HELPER"

if [ ! -x "$HELPER" ]; then
	echo "tsc-zero-delta: missing helper binary at $HELPER"
	exec /usr/local/bin/vmcall_exit 1
fi

set +e
"$HELPER"
STATUS=$?
set -e

echo "========================================"

exec /usr/local/bin/vmcall_exit "$STATUS"
