#!/bin/sh

set -eu

HELPER=/test/randomness_probe
SEED=$(sed -n 's/.*dhyve\.test_seed=\([^ ]*\).*/\1/p' /proc/cmdline)
PIDS=""

if [ -z "$SEED" ]; then
    SEED="unknown"
fi

if [ ! -x "$HELPER" ]; then
    echo "randomness: missing helper binary at $HELPER"
    exec /usr/local/bin/vmcall_exit 1
fi

echo "========================================"
echo "DHYVE TEST LAYER: randomness"
echo "========================================"
echo "seed=${SEED}"
echo "pid=$$"
echo "cwd=$(pwd)"
echo "helper=$HELPER"

echo "-- phase=early --"
"$HELPER" early

mkdir -p /tmp/randomness
printf 'alpha\n' > /tmp/randomness/input.txt
cp /tmp/randomness/input.txt /tmp/randomness/copy.txt
rm -f /tmp/randomness/copy.txt

echo "-- phase=mid --"
"$HELPER" mid

echo "-- phase=children --"
for idx in 0 1 2 3; do
    "$HELPER" "child-${idx}" &
    PIDS="$PIDS $!"
done

for pid in $PIDS; do
    wait "$pid"
done

echo "-- phase=late --"
"$HELPER" late

echo "randomness: success"
echo "========================================"

exec /usr/local/bin/vmcall_exit 0
