#!/bin/sh

set -eu

BUSY_SPIN=/test/busy_spin
DELAYED_KILL=/test/delayed_kill

echo "========================================"
echo "DHYVE TEST LAYER: busy-spin-starvation"
echo "========================================"
echo "pid=$$"
echo "busy_spin=$BUSY_SPIN"
echo "delayed_kill=$DELAYED_KILL"

if [ ! -x "$BUSY_SPIN" ]; then
	echo "busy-spin-starvation: missing helper at $BUSY_SPIN"
	exec /usr/local/bin/vmcall_exit 1
fi

if [ ! -x "$DELAYED_KILL" ]; then
	echo "busy-spin-starvation: missing helper at $DELAYED_KILL"
	exec /usr/local/bin/vmcall_exit 1
fi

echo "phase=before"

"$BUSY_SPIN" &
SPIN_PID=$!
echo "phase=busy-spin"
echo "busy-spin.probe=spawned pid=$SPIN_PID"

"$DELAYED_KILL" "$SPIN_PID" 200

echo "busy-spin.after-kill"
echo "busy-spin-starvation: success"
echo "========================================"

exec /usr/local/bin/vmcall_exit 0
