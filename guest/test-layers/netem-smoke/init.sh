#!/bin/sh

set -eu

HELPER=/test/netem_probe
WORKDIR=/tmp/netem-smoke
READY_DIR="$WORKDIR/ready"
LOG_DIR="$WORKDIR/logs"
LEFT_NS=left
RIGHT_NS=right
LEFT_VETH=veth-left
RIGHT_VETH=veth-right
LEFT_IP=10.10.0.1/24
RIGHT_IP=10.10.0.2/24
RIGHT_IP_HOST=10.10.0.2
PORT=24101
REQUESTS=4
SERVER_PID=""

die() {
    echo "netem-smoke: ERROR: $*"
    cleanup
    exec /usr/local/bin/vmcall_exit 1
}

cleanup() {
    if [ -n "$SERVER_PID" ]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    ip netns del "$LEFT_NS" 2>/dev/null || true
    ip netns del "$RIGHT_NS" 2>/dev/null || true
}

wait_for_file() {
    path="$1"
    max_loops="$2"
    count=0
    while [ ! -f "$path" ] && [ "$count" -lt "$max_loops" ]; do
        count=$((count + 1))
        if [ $((count % 1000)) -eq 0 ]; then
            usleep 1000
        fi
    done
    [ -f "$path" ]
}

run_client() {
    phase="$1"
    actions="$2"

    ip netns exec "$LEFT_NS" "$HELPER" client \
        --phase "$phase" \
        --log "$LOG_DIR/${phase}.log" \
        --transcript "$LOG_DIR/${phase}.transcript" \
        --host "$RIGHT_IP_HOST" \
        --port "$PORT" \
        --actions "$actions"
}

mkdir -p "$READY_DIR" "$LOG_DIR"

if [ ! -x "$HELPER" ]; then
    die "missing helper binary at $HELPER"
fi

echo "========================================"
echo "DHYVE TEST LAYER: netem-smoke"
echo "========================================"
echo "workdir=$WORKDIR"
echo "helper=$HELPER"
echo "requests=$REQUESTS"

modprobe veth 2>/dev/null || true
modprobe sch_netem 2>/dev/null || true

mkdir -p /run/netns
ip netns add "$LEFT_NS"
ip netns add "$RIGHT_NS"
ip link add "$LEFT_VETH" type veth peer name "$RIGHT_VETH"
ip link set "$LEFT_VETH" netns "$LEFT_NS"
ip link set "$RIGHT_VETH" netns "$RIGHT_NS"

ip -n "$LEFT_NS" addr add "$LEFT_IP" dev "$LEFT_VETH"
ip -n "$RIGHT_NS" addr add "$RIGHT_IP" dev "$RIGHT_VETH"
ip -n "$LEFT_NS" link set lo up
ip -n "$RIGHT_NS" link set lo up
ip -n "$LEFT_NS" link set "$LEFT_VETH" up
ip -n "$RIGHT_NS" link set "$RIGHT_VETH" up

ip netns exec "$RIGHT_NS" "$HELPER" server \
    --ready "$READY_DIR/server.ready" \
    --log "$LOG_DIR/server.log" \
    --transcript "$LOG_DIR/server.transcript" \
    --port "$PORT" \
    --requests "$REQUESTS" &
SERVER_PID=$!

if ! wait_for_file "$READY_DIR/server.ready" 10000000; then
    die "server did not become ready"
fi

echo "phase=baseline"
run_client baseline ping:alpha,ping:beta

ip netns exec "$LEFT_NS" tc qdisc add dev "$LEFT_VETH" root netem delay 40ms reorder 100% gap 2 ||
    die "failed to add netem delay/reorder qdisc"

echo "phase=delay-reorder"
run_client delay-reorder ping:gamma,ping:delta

ip netns exec "$LEFT_NS" tc qdisc del dev "$LEFT_VETH" root ||
    die "failed to remove qdisc"
ip netns exec "$LEFT_NS" tc qdisc add dev "$LEFT_VETH" root netem loss 100% ||
    die "failed to add drop qdisc"

echo "phase=drop"
run_client drop drop:omega

if ! wait "$SERVER_PID"; then
    die "server failed"
fi
SERVER_PID=""

for file in \
    "$LOG_DIR/server.transcript" \
    "$LOG_DIR/baseline.transcript" \
    "$LOG_DIR/delay-reorder.transcript" \
    "$LOG_DIR/drop.transcript"
do
    if [ ! -f "$file" ]; then
        die "missing transcript $file"
    fi
done

SERVER_HASH=$(sha256sum "$LOG_DIR/server.transcript" | awk '{print $1}')
BASE_HASH=$(sha256sum "$LOG_DIR/baseline.transcript" | awk '{print $1}')
REORDER_HASH=$(sha256sum "$LOG_DIR/delay-reorder.transcript" | awk '{print $1}')
DROP_HASH=$(sha256sum "$LOG_DIR/drop.transcript" | awk '{print $1}')

cat \
    "$LOG_DIR/server.transcript" \
    "$LOG_DIR/baseline.transcript" \
    "$LOG_DIR/delay-reorder.transcript" \
    "$LOG_DIR/drop.transcript" > "$LOG_DIR/combined.transcript"
COMBINED_HASH=$(sha256sum "$LOG_DIR/combined.transcript" | awk '{print $1}')

echo "-- transcripts --"
printf 'server.sha256=%s\n' "$SERVER_HASH"
printf 'baseline.sha256=%s\n' "$BASE_HASH"
printf 'delay-reorder.sha256=%s\n' "$REORDER_HASH"
printf 'drop.sha256=%s\n' "$DROP_HASH"
printf 'combined.sha256=%s\n' "$COMBINED_HASH"

echo "-- server.transcript --"
cat "$LOG_DIR/server.transcript"
echo "-- baseline.transcript --"
cat "$LOG_DIR/baseline.transcript"
echo "-- delay-reorder.transcript --"
cat "$LOG_DIR/delay-reorder.transcript"
echo "-- drop.transcript --"
cat "$LOG_DIR/drop.transcript"

echo "netem-smoke: success"
echo "========================================"

cleanup
exec /usr/local/bin/vmcall_exit 0
