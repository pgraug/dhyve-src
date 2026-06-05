#!/bin/sh

set -eu

BUSY_SPIN=/test/busy_spin
DELAYED_KILL=/test/delayed_kill
PAGE_TOUCH=/test/page_touch

echo "========================================"
echo "DHYVE TEST LAYER: timer-fence-mtrap"
echo "========================================"
echo "pid=$$"
echo "busy_spin=$BUSY_SPIN"
echo "delayed_kill=$DELAYED_KILL"
echo "page_touch=$PAGE_TOUCH"

for helper in "$BUSY_SPIN" "$DELAYED_KILL" "$PAGE_TOUCH"; do
	if [ ! -x "$helper" ]; then
		echo "timer-fence-mtrap: missing helper at $helper"
		exec /usr/local/bin/vmcall_exit 1
	fi
done

echo "phase=before"

"$BUSY_SPIN" &
SPIN_PID=$!
echo "phase=busy-spin"
echo "busy-spin.probe=spawned pid=$SPIN_PID"

echo "phase=page-touch"
"$PAGE_TOUCH" 512 64 > /tmp/timer-fence-mtrap-page-touch.log 2>&1

echo "-- page-touch.log --"
cat /tmp/timer-fence-mtrap-page-touch.log

"$DELAYED_KILL" "$SPIN_PID" 200

echo "busy-spin.after-kill"
echo "timer-fence-mtrap: success"
echo "========================================"

exec /usr/local/bin/vmcall_exit 0
