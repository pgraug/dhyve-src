#!/bin/sh

set -eu

WORKDIR=/tmp/nerdctl-compose-smoke
ROOT_DIR="$WORKDIR/root"
STATE_DIR=/run/containerd
LOG_DIR="$WORKDIR/logs"
CONTAINERD_CONFIG="$WORKDIR/containerd.toml"
BIN_DIR=/test/bin
IMAGE_TAR=/test/container-image.tar
ADDRESS="$STATE_DIR/containerd.sock"
NAMESPACE=dhyve-test
CONTAINERD="$BIN_DIR/containerd"
NERDCTL="$BIN_DIR/nerdctl"
SHIM_V2="$BIN_DIR/containerd-shim-runc-v2"
RUNC_REAL="$BIN_DIR/runc.real"
RUNC_WRAPPER="$BIN_DIR/runc"
CONTAINERD_PID=""

die() {
	echo "nerdctl-compose-smoke: ERROR: $*"
	cleanup
	exec /usr/local/bin/vmcall_exit 1
}

cleanup() {
	if [ -n "$CONTAINERD_PID" ]; then
		kill "$CONTAINERD_PID" 2>/dev/null || true
		wait "$CONTAINERD_PID" 2>/dev/null || true
	fi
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
if [ ! -f "$IMAGE_TAR" ]; then
	die "missing image tar at $IMAGE_TAR"
fi

export PATH="$BIN_DIR:$PATH"
export LD_LIBRARY_PATH="/test/lib:/test/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export CONTAINERD_SUPPRESS_DEPRECATION_WARNINGS=true
export CONTAINERD_SNAPSHOTTER=native

echo "========================================"
echo "DHYVE TEST LAYER: nerdctl-compose-smoke"
echo "========================================"

mkdir -p /usr/lib
cp -f /test/usr/lib/libseccomp.so.2.5.5 /usr/lib/ ||
	die "installing libseccomp into guest failed"
ln -sf libseccomp.so.2.5.5 /usr/lib/libseccomp.so.2

mkdir -p /opt/cni/bin
cp -a /test/cni/bin/. /opt/cni/bin/ ||
	die "installing CNI plugins failed"

"$RUNC_WRAPPER" --version || die "wrapped runc --version failed"

mkdir -p /sys/fs/cgroup
if ! grep -q ' /sys/fs/cgroup ' /proc/mounts; then
	mount -t cgroup2 none /sys/fs/cgroup 2>/dev/null || true
fi

CGROUP_FSTYPE=absent
if grep -q ' /sys/fs/cgroup ' /proc/mounts; then
	CGROUP_FSTYPE=$(awk '$2 == "/sys/fs/cgroup" { print $3; exit }' \
	    /proc/mounts)
fi
echo "cgroup.mount=$CGROUP_FSTYPE"

echo "phase=start-containerd"
"$CONTAINERD" --version || die "containerd --version failed"
"$SHIM_V2" -v || die "shim -v failed"

"$CONTAINERD" \
	--config "$CONTAINERD_CONFIG" \
	--log-level debug \
	--address "$ADDRESS" \
	--root "$ROOT_DIR" \
	--state "$STATE_DIR" \
	>"$LOG_DIR/containerd.log" 2>&1 &
CONTAINERD_PID=$!
echo "containerd.pid=$CONTAINERD_PID"

if ! wait_for_socket "$ADDRESS" "$CONTAINERD_PID" 30; then
	echo "-- containerd.log --"
	cat "$LOG_DIR/containerd.log" 2>/dev/null || true
	if ! kill -0 "$CONTAINERD_PID" 2>/dev/null; then
		die "containerd exited before becoming ready"
	fi
	die "containerd did not become ready"
fi

echo "phase=nerdctl-version"
"$NERDCTL" --version || die "nerdctl --version failed"

echo "phase=nerdctl-load"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
    --snapshotter native load -i "$IMAGE_TAR" >"$LOG_DIR/nerdctl-load.log" 2>&1; then
	echo "-- nerdctl-load.log --"
	cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true
	die "nerdctl load failed"
fi
echo "-- nerdctl-load.log --"
cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true

echo "phase=nerdctl-images"
"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
    --snapshotter native images >"$LOG_DIR/nerdctl-images.log" 2>&1 || true
cat "$LOG_DIR/nerdctl-images.log" 2>/dev/null || true

echo "phase=nerdctl-compose-up"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
    --snapshotter native compose -f /test/compose.yaml up >"$LOG_DIR/nerdctl-compose-up.log" 2>&1; then
	echo "-- nerdctl-compose-up.log --"
	cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true
	die "nerdctl compose up failed"
fi
echo "-- nerdctl-compose-up.log --"
cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true

echo "phase=nerdctl-compose-down"
"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
    --snapshotter native compose -f /test/compose.yaml down >"$LOG_DIR/nerdctl-compose-down.log" 2>&1 || true
cat "$LOG_DIR/nerdctl-compose-down.log" 2>/dev/null || true

echo "nerdctl-compose-smoke: success"
echo "========================================"

cleanup
exec /usr/local/bin/vmcall_exit 0
