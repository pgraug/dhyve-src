#!/bin/sh

set -eu

WORKDIR=/tmp/director-dining-philosophers
RUNTIME_ROOT=/run/director-dining-philosophers-runtime
ROOT_DIR="$RUNTIME_ROOT/root"
STATE_DIR="$RUNTIME_ROOT/state"
LOG_DIR="$WORKDIR/logs"
CONTAINERD_CONFIG="$WORKDIR/containerd.toml"
BIN_DIR=/test/bin
IMAGE_TAR=/test/container-image.tar
ADDRESS="$STATE_DIR/containerd.sock"
NAMESPACE=dhyve-director
CONTAINERD="$BIN_DIR/containerd"
NERDCTL="$BIN_DIR/nerdctl"
SHIM_V2="$BIN_DIR/containerd-shim-runc-v2"
RUNC_REAL="$BIN_DIR/runc.real"
RUNC_WRAPPER="$BIN_DIR/runc"
COMPOSE_FILE=/test/compose.yaml
NETCONFPATH=/etc/cni/net.d
NETWORK_NAME=dhyve-philosophers
NETWORK_SUBNET=10.42.0.0/24
NETWORK_GATEWAY=10.42.0.1
SNAPSHOTTER=overlayfs
SYNC_DIR=/run/director-dining-philosophers-sync
CONTAINERD_PID=""

die()
{
	echo "director-dining-philosophers: ERROR: $*"
	cleanup
	exec /usr/local/bin/vmcall_exit 1
}

cleanup()
{
	if [ -x "$NERDCTL" ] && [ -S "$ADDRESS" ]; then
		"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" down \
		    >/dev/null 2>&1 || true
	fi
	if [ -n "$CONTAINERD_PID" ]; then
		kill "$CONTAINERD_PID" 2>/dev/null || true
		wait "$CONTAINERD_PID" 2>/dev/null || true
	fi
	umount "$RUNTIME_ROOT" 2>/dev/null || true
	rm -rf "$SYNC_DIR"
}

trap cleanup EXIT INT TERM

wait_for_socket()
{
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

wait_for_file()
{
	path="$1"
	max_loops="$2"
	count=0

	while [ ! -f "$path" ] && [ "$count" -lt "$max_loops" ]; do
		count=$((count + 1))
		sleep 1
	done

	[ -f "$path" ]
}

wait_for_log()
{
	service="$1"
	expected="$2"
	max_loops="$3"
	count=0

	while [ "$count" -lt "$max_loops" ]; do
		if "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" logs "$service" \
		    2>/dev/null | grep -Fq "$expected"; then
			return 0
		fi
		count=$((count + 1))
		sleep 1
	done

	return 1
}

dump_service_logs()
{
	for service in table phil0 phil1 phil2 phil3 phil4 starter; do
		echo "-- $service.log --"
		"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" \
		    logs "$service" 2>&1 || true
	done
}

wait_for_ready_files()
{
	for name in table-ready phil0-ready phil1-ready phil2-ready phil3-ready \
	    phil4-ready; do
		if ! wait_for_file "$SYNC_DIR/$name" 60; then
			return 1
		fi
	done

	return 0
}

mkdir -p "$WORKDIR" "$RUNTIME_ROOT" "$LOG_DIR" "$NETCONFPATH"

# Containerd's overlayfs snapshotter needs upper/work dirs on a real writable
# filesystem rather than the guest's overlay-backed root.
if ! grep -q " $RUNTIME_ROOT tmpfs " /proc/mounts; then
	mount -t tmpfs -o mode=0755,size=1G tmpfs "$RUNTIME_ROOT" ||
		die "mounting tmpfs runtime root failed"
fi

mkdir -p "$ROOT_DIR" "$STATE_DIR"

cat >"$CONTAINERD_CONFIG" <<EOF
version = 3
disabled_plugins = ["io.containerd.grpc.v1.cri"]

[plugins.'io.containerd.cri.v1.runtime'.containerd.runtimes.runc.options]
  BinaryName = '$RUNC_WRAPPER'
EOF

cat >"$NETCONFPATH/10-dhyve-philosophers.conflist" <<EOF
{
  "cniVersion": "1.0.0",
  "name": "$NETWORK_NAME",
  "plugins": [
    {
      "type": "bridge",
      "bridge": "dhyve0",
      "isGateway": true,
      "hairpinMode": true,
      "ipMasq": false,
      "ipam": {
        "type": "host-local",
        "ranges": [
          [
            {
              "subnet": "$NETWORK_SUBNET",
              "gateway": "$NETWORK_GATEWAY"
            }
          ]
        ],
        "routes": [
          {
            "dst": "0.0.0.0/0"
          }
        ]
      }
    },
    {
      "type": "tuning"
    }
  ]
}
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
export LD_LIBRARY_PATH="/test/usr/lib:/test/rootfs/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export CONTAINERD_SUPPRESS_DEPRECATION_WARNINGS=true
export CONTAINERD_SNAPSHOTTER="$SNAPSHOTTER"
export CNI_PATH=/opt/cni/bin
export NETCONFPATH

echo "========================================"
echo "DHYVE TEST LAYER: director-dining-philosophers"
echo "========================================"

mkdir -p /usr/lib /usr/sbin
cp -a /test/usr/lib/. /usr/lib/ ||
	die "installing user-space libraries into guest failed"
cp -a /test/usr/sbin/. /usr/sbin/ ||
	die "installing iptables into guest failed"

export PATH="/usr/sbin:$PATH"

mkdir -p /opt/cni/bin
cp -a /test/cni/bin/. /opt/cni/bin/ ||
	die "installing CNI plugins failed"

rm -rf "$SYNC_DIR"
mkdir -p "$SYNC_DIR"

modprobe bridge 2>/dev/null || true
modprobe br_netfilter 2>/dev/null || true
modprobe overlay 2>/dev/null || true
modprobe veth 2>/dev/null || true

mkdir -p /sys/fs/cgroup
if ! grep -q ' /sys/fs/cgroup ' /proc/mounts; then
	mount -t cgroup2 none /sys/fs/cgroup 2>/dev/null || true
fi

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

if ! wait_for_socket "$ADDRESS" "$CONTAINERD_PID" 30; then
	cat "$LOG_DIR/containerd.log" 2>/dev/null || true
	if ! kill -0 "$CONTAINERD_PID" 2>/dev/null; then
		die "containerd exited before becoming ready"
	fi
	die "containerd did not become ready"
fi

echo "phase=nerdctl-load"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" load -i "$IMAGE_TAR" >"$LOG_DIR/nerdctl-load.log" 2>&1; then
	cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true
	die "nerdctl load failed"
fi
cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true

echo "phase=compose-up"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" up -d \
	    >"$LOG_DIR/nerdctl-compose-up.log" 2>&1; then
	cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true
	die "nerdctl compose up failed"
fi
cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true

echo "phase=wait-table"
if ! wait_for_log table "table-ready" 30; then
	dump_service_logs
	die "table did not become ready"
fi

echo "phase=wait-ready-files"
if ! wait_for_ready_files; then
	dump_service_logs
	die "not all services became ready"
fi

echo "director-dining-philosophers: signalling ready"
/usr/local/bin/vmcall_probe ready 1 0

echo "phase=start-workload"
printf 'start\n' >"$SYNC_DIR/start" || die "creating start marker failed"

echo "phase=wait-completion"
if ! wait_for_log table "SIMULATION_COMPLETE" 120; then
	dump_service_logs
	die "simulation did not complete"
fi

for service in phil0 phil1 phil2 phil3 phil4; do
	echo "phase=wait-$service-exit"
	if ! wait_for_log "$service" "PHILOSOPHER_DONE" 30; then
		dump_service_logs
		die "$service did not finish"
	fi
done

echo "phase=table-logs"
"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" logs table

echo "director-dining-philosophers: workload complete"
/usr/local/bin/vmcall_probe stop 2 0

echo "director-dining-philosophers: success"
echo "========================================"

cleanup
trap - EXIT INT TERM
exec /usr/local/bin/vmcall_exit 0
