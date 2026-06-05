#!/bin/sh
set -eu

echo "director-path-test: booted"
echo "director-path-test: heuristic-ready-pattern-match"

# Busy loop instead of sleep to avoid timer interrupt differences
i=0
while [ $i -lt 1000000 ]; do
    i=$((i + 1))
done
echo "director-path-test: after-busy-loop"
/usr/local/bin/vmcall_probe stop 1 0 0

echo "director-path-test: running some workload"
i=0
while [ $i -lt 200000 ]; do
    i=$((i + 1))
done

echo "director-path-test: log-stop-pattern-match"
i=0
while [ $i -lt 1000000 ]; do
    i=$((i + 1))
done
echo "director-path-test: after-busy-loop-again"
/usr/local/bin/vmcall_probe stop 2 0 0

echo "director-path-test: final-stop"
/usr/local/bin/vmcall_probe stop 3 0 0

echo "director-path-test: should not reach here"
