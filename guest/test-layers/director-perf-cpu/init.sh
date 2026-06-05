#!/bin/sh

set -eu

BENCH_ARGS="1000000000"
if [ -f /test/bench.conf ]; then
	. /test/bench.conf
fi

echo "director-perf-cpu: booted"
echo "director-perf-cpu: signalling ready"
/usr/local/bin/vmcall_probe ready 1 0

echo "director-perf-cpu: resumed after ready"
set -- $BENCH_ARGS
/test/bench "$@"

echo "director-perf-cpu: signalling stop"
/usr/local/bin/vmcall_probe stop 2 0

echo "director-perf-cpu: resumed after stop"
exec /usr/local/bin/vmcall_exit 0
