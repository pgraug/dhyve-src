#!/bin/sh

set -eu

WRITER=/test/race_writer
OUTFILE=/tmp/race-file.out
SEED=$(sed -n 's/.*dhyve\.test_seed=\([^ ]*\).*/\1/p' /proc/cmdline)

if [ -z "$SEED" ]; then
	SEED="0"
fi

if [ ! -x "$WRITER" ]; then
	echo "race-file: missing helper at $WRITER"
	exec /usr/local/bin/vmcall_exit 1
fi

echo "========================================"
echo "DHYVE TEST LAYER: race-file"
echo "========================================"
echo "seed=${SEED}"
echo "outfile=${OUTFILE}"

rm -f "$OUTFILE"

"$WRITER" A "$OUTFILE" 120 1000 &
PID_A=$!

"$WRITER" B "$OUTFILE" 120 3000 &
PID_B=$!

wait "$PID_A"
wait "$PID_B"

HASH=$(sha256sum "$OUTFILE" | awk '{print $1}')
BYTES=$(wc -c < "$OUTFILE")

echo "-- result --"
echo "bytes=${BYTES}"
echo "sha256=${HASH}"
echo "-- file contents --"
cat "$OUTFILE"

echo "race-file: success"
echo "========================================"

exec /usr/local/bin/vmcall_exit 0
