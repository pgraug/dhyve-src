#!/bin/sh
set -eu

echo "director-path-test: booted"
echo "director-path-test: heuristic-ready-pattern-match"
sleep 5
echo "director-path-test: after-sleep-5"
/usr/local/bin/vmcall_probe stop 1 0 0

echo "director-path-test: running some workload"
sleep 1

echo "director-path-test: log-stop-pattern-match"
sleep 5
echo "director-path-test: after-sleep-5-again"
/usr/local/bin/vmcall_probe stop 2 0 0

echo "director-path-test: final-stop"
/usr/local/bin/vmcall_probe stop 3 0 0

echo "director-path-test: should not reach here"
