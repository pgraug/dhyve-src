#!/bin/sh

set -eu

BENCH_ARGS="1000 5000"
if [ -f /test/bench.conf ]; then
	. /test/bench.conf
fi

echo "director-perf-wait: booted"
echo "director-perf-wait: signalling ready"
/usr/local/bin/vmcall_probe ready 1 0

echo "director-perf-wait: resumed after ready"
set -- $BENCH_ARGS
/test/bench "$@"

echo "director-perf-wait: signalling stop"
/usr/local/bin/vmcall_probe stop 2 0

echo "director-perf-wait: resumed after stop"
exec /usr/local/bin/vmcall_exit 0
