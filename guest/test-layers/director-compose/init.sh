#!/bin/sh

set -eu

WORKDIR=/tmp/director-compose
ROOT_DIR="$WORKDIR/root"
STATE_DIR=/run/containerd
LOG_DIR="$WORKDIR/logs"
CONTAINERD_CONFIG="$WORKDIR/containerd.toml"
BIN_DIR=/test/bin
OCI_DIR=/test/images
ADDRESS="$STATE_DIR/containerd.sock"
NAMESPACE=dhyve-director
CONTAINERD="$BIN_DIR/containerd"
NERDCTL="$BIN_DIR/nerdctl"
SHIM_V2="$BIN_DIR/containerd-shim-runc-v2"
RUNC_REAL="$BIN_DIR/runc.real"
RUNC_WRAPPER="$BIN_DIR/runc"
COMPOSE_FILE=/test/compose.yaml
READY_FILE=/test/ready
NETWORK_FILE=/test/network.conflist
CONTAINERD_PID=""
READY_PATH=""

die() {
	echo "director-compose: ERROR: $*"
	cleanup
	exec /usr/local/bin/vmcall_exit 1
}

cleanup() {
	if [ -x "$NERDCTL" ] && [ -S "$ADDRESS" ]; then
		"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter native compose -f "$COMPOSE_FILE" down \
		    >/dev/null 2>&1 || true
	fi
	if [ -n "$CONTAINERD_PID" ]; then
		kill "$CONTAINERD_PID" 2>/dev/null || true
		wait "$CONTAINERD_PID" 2>/dev/null || true
	fi
}

trap cleanup EXIT INT TERM

dump_containerd_log() {
	echo "-- containerd.log --"
	cat "$LOG_DIR/containerd.log" 2>/dev/null || true
}

dump_compose_state() {
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native compose -f "$COMPOSE_FILE" ps -a \
	    >"$LOG_DIR/compose-ps.log" 2>&1 || true
	echo "-- compose-ps.log --"
	cat "$LOG_DIR/compose-ps.log" 2>/dev/null || true

	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native ps -a >"$LOG_DIR/nerdctl-ps.log" 2>&1 || true
	echo "-- nerdctl-ps.log --"
	cat "$LOG_DIR/nerdctl-ps.log" 2>/dev/null || true
}

wait_for_socket() {
	path="$1"
	pid="$2"
	max_loops="$3"
	count=0

	while [ ! -S "$path" ] && [ "$count" -lt "$max_loops" ]; do
		if ! kill -0 "$pid" 2>/dev/null; then
			return 2
		fi
		count=$((count + 1))
		sleep 1
	done

	[ -S "$path" ]
}

wait_for_file() {
	path="$1"
	max_loops="$2"
	count=0

	while [ ! -f "$path" ] && [ "$count" -lt "$max_loops" ]; do
		count=$((count + 1))
		sleep 1
	done

	[ -f "$path" ]
}

mkdir -p "$ROOT_DIR" "$STATE_DIR" "$LOG_DIR"

cat >"$CONTAINERD_CONFIG" <<EOF
version = 3
disabled_plugins = ["io.containerd.grpc.v1.cri"]

[plugins.'io.containerd.cri.v1.runtime'.containerd.runtimes.runc.options]
  BinaryName = '$RUNC_WRAPPER'
EOF

if [ ! -x "$CONTAINERD" ]; then
	die "missing containerd binary at $CONTAINERD"
fi
if [ ! -x "$NERDCTL" ]; then
	die "missing nerdctl binary at $NERDCTL"
fi
if [ ! -x "$SHIM_V2" ]; then
	die "missing shim binary at $SHIM_V2"
fi
if [ ! -x "$RUNC_REAL" ]; then
	die "missing runc binary at $RUNC_REAL"
fi
if [ ! -x "$RUNC_WRAPPER" ]; then
	die "missing runc wrapper at $RUNC_WRAPPER"
fi
if [ ! -f "$COMPOSE_FILE" ]; then
	die "missing compose file at $COMPOSE_FILE"
fi
if [ ! -d "$OCI_DIR" ]; then
	die "missing OCI image directory at $OCI_DIR"
fi
if [ ! -f "$READY_FILE" ]; then
	die "missing ready file path marker at $READY_FILE"
fi

READY_PATH=$(tr -d '\r' < "$READY_FILE")
if [ -z "$READY_PATH" ]; then
	die "ready file marker at $READY_FILE is empty"
fi
case "$READY_PATH" in
/*) ;;
*) READY_PATH="/test/$READY_PATH" ;;
esac

export PATH="$BIN_DIR:$PATH"
export LD_LIBRARY_PATH="/test/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export CONTAINERD_SUPPRESS_DEPRECATION_WARNINGS=true
export CONTAINERD_SNAPSHOTTER=native

echo "========================================"
echo "DHYVE TEST LAYER: director-compose"
echo "========================================"

mkdir -p /usr/lib
cp -a /test/usr/lib/. /usr/lib/ || die "installing guest libraries failed"

if [ -d /test/cni/bin ]; then
	mkdir -p /opt/cni/bin /etc/cni/net.d
	cp -a /test/cni/bin/. /opt/cni/bin/ || die "installing CNI plugins failed"
	export CNI_PATH=/opt/cni/bin
	export NETCONFPATH=/etc/cni/net.d
	if [ -f "$NETWORK_FILE" ]; then
		cp "$NETWORK_FILE" "$NETCONFPATH/10-director-compose.conflist" ||
		    die "installing CNI network config failed"
	fi
fi

mkdir -p /sys/fs/cgroup
if ! grep -q ' /sys/fs/cgroup ' /proc/mounts; then
	mount -t cgroup2 none /sys/fs/cgroup 2>/dev/null || true
fi

echo "phase=start-containerd"
"$CONTAINERD" --version || die "containerd --version failed"
"$SHIM_V2" -v || die "shim -v failed"

echo "director-compose: starting containerd"
"$CONTAINERD" \
	--config "$CONTAINERD_CONFIG" \
	--log-level debug \
	--address "$ADDRESS" \
	--root "$ROOT_DIR" \
	--state "$STATE_DIR" \
	>"$LOG_DIR/containerd.log" 2>&1 &
CONTAINERD_PID=$!

if ! wait_for_socket "$ADDRESS" "$CONTAINERD_PID" 30; then
	dump_containerd_log
	if ! kill -0 "$CONTAINERD_PID" 2>/dev/null; then
		die "containerd exited before becoming ready"
	fi
	die "containerd did not become ready"
fi

echo "phase=nerdctl-version"
"$NERDCTL" --version || die "nerdctl --version failed"

echo "phase=nerdctl-load"
for image_tar in "$OCI_DIR"/*.tar; do
	[ -e "$image_tar" ] || continue
	echo "director-compose: loading $(basename "$image_tar")"
	if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native load -i "$image_tar" \
	    >"$LOG_DIR/nerdctl-load.log" 2>&1; then
		cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true
		dump_containerd_log
		die "failed to load $(basename "$image_tar")"
	fi
	cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true
done

echo "phase=compose-up"
echo "director-compose: starting compose workload"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native compose -f "$COMPOSE_FILE" up -d \
	    >"$LOG_DIR/nerdctl-compose-up.log" 2>&1; then
	cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true
	dump_compose_state
	dump_containerd_log
	die "nerdctl compose up failed"
fi
	cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true

echo "phase=wait-ready"
echo "director-compose: waiting for readiness marker"
if ! wait_for_file "$READY_PATH" 300; then
	dump_compose_state
	dump_containerd_log
	die "ready marker not observed at $READY_PATH"
fi

echo "director-compose: signalling ready"
/usr/local/bin/vmcall_probe ready 1 0

echo "director-compose: ready; waiting for director stop"
while :; do
	sleep 3600 &
	wait $!
done
