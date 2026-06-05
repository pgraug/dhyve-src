#!/bin/sh

set -eu

HELPER=/test/process_net_probe
WORKDIR=/tmp/process-net
READY_DIR="$WORKDIR/ready"
LOG_DIR="$WORKDIR/logs"
CONTROL_SOCK="$WORKDIR/control.sock"
TCP_PORT=24001
CONTROL_PID=""
SERVER_PID=""
WORKER_A_PID=""
WORKER_B_PID=""

die() {
    echo "process-net: ERROR: $*"
    cleanup
    exec /usr/local/bin/vmcall_exit 1
}

cleanup() {
    for pid in "$WORKER_A_PID" "$WORKER_B_PID" "$SERVER_PID" "$CONTROL_PID"; do
        if [ -n "$pid" ]; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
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

wait_for_exit() {
    pid="$1"
    name="$2"

    if ! wait "$pid"; then
        die "$name failed"
    fi
}

mkdir -p "$READY_DIR" "$LOG_DIR"
rm -f "$CONTROL_SOCK"

if [ ! -x "$HELPER" ]; then
    die "missing helper binary at $HELPER"
fi

echo "========================================"
echo "DHYVE TEST LAYER: process-net"
echo "========================================"
echo "workdir=$WORKDIR"
echo "helper=$HELPER"

"$HELPER" control-server \
    --ready "$READY_DIR/control-server.ready" \
    --log "$LOG_DIR/control-server.log" \
    --transcript "$LOG_DIR/control-server.transcript" \
    --control-sock "$CONTROL_SOCK" &
CONTROL_PID=$!

if ! wait_for_file "$READY_DIR/control-server.ready" 10000000; then
    die "control server did not become ready"
fi

"$HELPER" tcp-server \
    --ready "$READY_DIR/tcp-server.ready" \
    --log "$LOG_DIR/tcp-server.log" \
    --transcript "$LOG_DIR/tcp-server.transcript" \
    --port "$TCP_PORT" \
    --requests 3 &
SERVER_PID=$!

if ! wait_for_file "$READY_DIR/tcp-server.ready" 10000000; then
    die "tcp server did not become ready"
fi

"$HELPER" worker \
    --ready "$READY_DIR/worker-a.ready" \
    --log "$LOG_DIR/worker-a.log" \
    --transcript "$LOG_DIR/worker-a.transcript" \
    --tcp-port "$TCP_PORT" \
    --control-sock "$CONTROL_SOCK" \
    --worker worker-a \
    --generation 1 \
    --actions tcp:alpha,tcp:beta,control:checkpoint &
WORKER_A_PID=$!

if ! wait_for_file "$READY_DIR/worker-a.ready" 10000000; then
    die "worker-a did not become ready"
fi

wait_for_exit "$WORKER_A_PID" worker-a
WORKER_A_PID=""

"$HELPER" worker \
    --ready "$READY_DIR/worker-b-1.ready" \
    --log "$LOG_DIR/worker-b-1.log" \
    --transcript "$LOG_DIR/worker-b.transcript" \
    --tcp-port "$TCP_PORT" \
    --control-sock "$CONTROL_SOCK" \
    --worker worker-b \
    --generation 1 \
    --actions control:prepare-restart &
WORKER_B_PID=$!

if ! wait_for_file "$READY_DIR/worker-b-1.ready" 10000000; then
    die "worker-b generation 1 did not become ready"
fi

wait_for_exit "$WORKER_B_PID" worker-b-generation-1
WORKER_B_PID=""

echo "process-net: restarting worker-b"

"$HELPER" worker \
    --ready "$READY_DIR/worker-b-2.ready" \
    --log "$LOG_DIR/worker-b-2.log" \
    --transcript "$LOG_DIR/worker-b.transcript" \
    --tcp-port "$TCP_PORT" \
    --control-sock "$CONTROL_SOCK" \
    --worker worker-b \
    --generation 2 \
    --actions tcp:gamma,control:finalize &
WORKER_B_PID=$!

if ! wait_for_file "$READY_DIR/worker-b-2.ready" 10000000; then
    die "worker-b generation 2 did not become ready"
fi

wait_for_exit "$WORKER_B_PID" worker-b-generation-2
WORKER_B_PID=""
wait_for_exit "$SERVER_PID" tcp-server
SERVER_PID=""
wait_for_exit "$CONTROL_PID" control-server
CONTROL_PID=""

for file in \
    "$LOG_DIR/control-server.transcript" \
    "$LOG_DIR/tcp-server.transcript" \
    "$LOG_DIR/worker-a.transcript" \
    "$LOG_DIR/worker-b.transcript"
do
    if [ ! -f "$file" ]; then
        die "missing transcript $file"
    fi
done

CONTROL_HASH=$(sha256sum "$LOG_DIR/control-server.transcript" | awk '{print $1}')
SERVER_HASH=$(sha256sum "$LOG_DIR/tcp-server.transcript" | awk '{print $1}')
A_HASH=$(sha256sum "$LOG_DIR/worker-a.transcript" | awk '{print $1}')
B_HASH=$(sha256sum "$LOG_DIR/worker-b.transcript" | awk '{print $1}')

cat \
    "$LOG_DIR/control-server.transcript" \
    "$LOG_DIR/tcp-server.transcript" \
    "$LOG_DIR/worker-a.transcript" \
    "$LOG_DIR/worker-b.transcript" > "$LOG_DIR/combined.transcript"
COMBINED_HASH=$(sha256sum "$LOG_DIR/combined.transcript" | awk '{print $1}')

echo "-- transcripts --"
printf 'control.sha256=%s\n' "$CONTROL_HASH"
printf 'server.sha256=%s\n' "$SERVER_HASH"
printf 'worker-a.sha256=%s\n' "$A_HASH"
printf 'worker-b.sha256=%s\n' "$B_HASH"
printf 'combined.sha256=%s\n' "$COMBINED_HASH"

echo "-- control-server.transcript --"
cat "$LOG_DIR/control-server.transcript"
echo "-- tcp-server.transcript --"
cat "$LOG_DIR/tcp-server.transcript"
echo "-- worker-a.transcript --"
cat "$LOG_DIR/worker-a.transcript"
echo "-- worker-b.transcript --"
cat "$LOG_DIR/worker-b.transcript"

echo "process-net: success"
echo "========================================"

exec /usr/local/bin/vmcall_exit 0
