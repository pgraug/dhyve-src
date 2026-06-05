#!/bin/sh
set -eu

echo "director-log-patterns: booted"
echo "director-log-patterns: heuristic-ready-pattern-match"
sleep 5
echo "director-log-patterns: after-sleep-5"
/usr/local/bin/vmcall_probe stop 1 0 0

echo "director-log-patterns: running some workload"
sleep 1

echo "director-log-patterns: log-stop-pattern-match"
sleep 5
echo "director-log-patterns: after-sleep-5-again"
/usr/local/bin/vmcall_probe stop 2 0 0

echo "director-log-patterns: exiting cleanly"
exec /usr/local/bin/vmcall_exit 0
