#!/bin/sh

set -eu

WORKDIR=/tmp/nerdctl-compose-network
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
COMPOSE_FILE=/test/compose.yaml
NETCONFPATH=/etc/cni/net.d
NETWORK_NAME=dhyve-testnet
NETWORK_SUBNET=10.41.0.0/24
NETWORK_GATEWAY=10.41.0.1
CONTAINERD_PID=""

die() {
	echo "nerdctl-compose-network: ERROR: $*"
	cleanup
	exec /usr/local/bin/vmcall_exit 1
}

cleanup() {
	if [ -x "$NERDCTL" ] && [ -S "$ADDRESS" ]; then
		"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter native compose -f "$COMPOSE_FILE" down \
		    >"$LOG_DIR/nerdctl-compose-down.log" 2>&1 || true
	fi
	if [ -n "$CONTAINERD_PID" ]; then
		kill "$CONTAINERD_PID" 2>/dev/null || true
		wait "$CONTAINERD_PID" 2>/dev/null || true
	fi
	if [ -f "$LOG_DIR/nerdctl-compose-down.log" ]; then
		cat "$LOG_DIR/nerdctl-compose-down.log" 2>/dev/null || true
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

dump_network_state() {
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native network ls >"$LOG_DIR/nerdctl-network-ls.log" \
	    2>&1 || true
	echo "-- nerdctl-network-ls.log --"
	cat "$LOG_DIR/nerdctl-network-ls.log" 2>/dev/null || true

	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native network inspect "$NETWORK_NAME" \
	    >"$LOG_DIR/nerdctl-network-inspect.log" 2>&1 || true
	echo "-- nerdctl-network-inspect.log --"
	cat "$LOG_DIR/nerdctl-network-inspect.log" 2>/dev/null || true

	ip addr show >"$LOG_DIR/ip-addr.log" 2>&1 || true
	echo "-- ip-addr.log --"
	cat "$LOG_DIR/ip-addr.log" 2>/dev/null || true

	ip link show >"$LOG_DIR/ip-link.log" 2>&1 || true
	echo "-- ip-link.log --"
	cat "$LOG_DIR/ip-link.log" 2>/dev/null || true
}


dump_network_summary() {
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native network ls >"$LOG_DIR/nerdctl-network-ls.log" \
	    2>&1 || true
	echo "-- nerdctl-network-ls.log --"
	cat "$LOG_DIR/nerdctl-network-ls.log" 2>/dev/null || true

	ip addr show >"$LOG_DIR/ip-addr.log" 2>&1 || true
	echo "-- ip-addr.log --"
	cat "$LOG_DIR/ip-addr.log" 2>/dev/null || true

	ip link show >"$LOG_DIR/ip-link.log" 2>&1 || true
	echo "-- ip-link.log --"
	cat "$LOG_DIR/ip-link.log" 2>/dev/null || true
}

dump_containerd_log() {
	echo "-- containerd.log --"
	cat "$LOG_DIR/containerd.log" 2>/dev/null || true
}

wait_for_log() {
	service="$1"
	expected="$2"
	max_loops="$3"
	log_file="$LOG_DIR/$service.wait.log"
	count=0

	while [ "$count" -lt "$max_loops" ]; do
		"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter native compose -f "$COMPOSE_FILE" logs "$service" \
		    >"$log_file" 2>&1 || true
		if grep -Fq "$expected" "$log_file"; then
			return 0
		fi
		count=$((count + 1))
		sleep 1
	done

	return 1
}

check_logs() {
	service="$1"
	expected="$2"
	log_file="$LOG_DIR/$service.log"

	if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native compose -f "$COMPOSE_FILE" logs "$service" \
	    >"$log_file" 2>&1; then
		cat "$log_file" 2>/dev/null || true
		die "failed to collect $service logs"
	fi

	echo "-- $service.log --"
	cat "$log_file"

	if ! grep -Fq "$expected" "$log_file"; then
		die "missing expected log line '$expected' in $service logs"
	fi
}

mkdir -p "$ROOT_DIR" "$STATE_DIR" "$LOG_DIR" "$NETCONFPATH"

cat >"$CONTAINERD_CONFIG" <<EOF
version = 3
disabled_plugins = ["io.containerd.grpc.v1.cri"]

[plugins.'io.containerd.cri.v1.runtime'.containerd.runtimes.runc.options]
  BinaryName = '$RUNC_WRAPPER'
EOF

cat >"$NETCONFPATH/10-dhyve-test.conflist" <<EOF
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
export CONTAINERD_SNAPSHOTTER=native
export CNI_PATH=/opt/cni/bin
export NETCONFPATH

echo "========================================"
echo "DHYVE TEST LAYER: nerdctl-compose-network"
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

modprobe bridge 2>/dev/null || true
modprobe br_netfilter 2>/dev/null || true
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
	    --snapshotter native load -i "$IMAGE_TAR" >"$LOG_DIR/nerdctl-load.log" 2>&1; then
	cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true
	dump_containerd_log
	die "nerdctl load failed"
fi
cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true

echo "phase=compose-up"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter native compose -f "$COMPOSE_FILE" up -d \
	    >"$LOG_DIR/nerdctl-compose-up.log" 2>&1; then
	cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true
	dump_compose_state
	dump_network_state
	dump_containerd_log
	die "nerdctl compose up failed"
fi
cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true

echo "phase=wait-server"
if ! wait_for_log server "server-ready port=29091" 30; then
	dump_compose_state
	dump_network_state
	dump_containerd_log
	die "server did not become ready"
fi

echo "phase=wait-client"
if ! wait_for_log client "client-done requests=3" 60; then
	dump_compose_state
	dump_network_state
	dump_containerd_log
	die "client did not complete successfully"
fi

echo "phase=check-logs"
check_logs server "server-done requests=3"
check_logs client "client-done requests=3"
check_logs client "client-connected host=server port=29091"

echo "phase=inspect-network"
dump_network_summary

echo "nerdctl-compose-network: success"
echo "========================================"

cleanup
exec /usr/local/bin/vmcall_exit 0
