#!/bin/sh

set -eu

WORKDIR=/tmp/postgres-pgbench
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
NETWORK_NAME=dhyve-postgres
NETWORK_SUBNET=10.44.0.0/24
NETWORK_GATEWAY=10.44.0.1
SNAPSHOTTER=native
CONTAINERD_PID=""
PIDS=""

die() {
	echo "postgres-pgbench: ERROR: $*"
	cleanup
	exec /usr/local/bin/vmcall_exit 1
}

cleanup() {
	rm -f "$WORKDIR/iptables.rules"
	if [ -x "$NERDCTL" ] && [ -S "$ADDRESS" ]; then
		"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" down \
		    >"$LOG_DIR/nerdctl-compose-down.log" 2>&1 || true
	fi
	if [ -n "$CONTAINERD_PID" ]; then
		kill "$CONTAINERD_PID" 2>/dev/null || true
		count=0
		while kill -0 "$CONTAINERD_PID" 2>/dev/null && [ "$count" -lt 5 ]; do
			count=$((count + 1))
			sleep 1
		done
		if kill -0 "$CONTAINERD_PID" 2>/dev/null; then
			kill -9 "$CONTAINERD_PID" 2>/dev/null || true
		fi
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

wait_for_healthy() {
	service="$1"
	max_loops="$2"
	count=0

	while [ "$count" -lt "$max_loops" ]; do
		if "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" exec \
		    -T "$service" pg_isready -U postgres > /dev/null 2>&1; then
			return 0
		fi
		count=$((count + 1))
		sleep 1
	done

	return 1
}

mkdir -p "$ROOT_DIR" "$STATE_DIR" "$LOG_DIR" "$NETCONFPATH"

cat >"$CONTAINERD_CONFIG" <<EOF
version = 3
disabled_plugins = ["io.containerd.grpc.v1.cri"]

[plugins.'io.containerd.cri.v1.runtime'.containerd.runtimes.runc.options]
  BinaryName = '$RUNC_WRAPPER'
EOF

cat >"$NETCONFPATH/10-dhyve-postgres.conflist" <<EOF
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
echo "DHYVE TEST LAYER: postgres-pgbench"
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

if [ -f /proc/sys/net/bridge/bridge-nf-call-iptables ]; then
	echo 1 > /proc/sys/net/bridge/bridge-nf-call-iptables ||
		die "enabling bridge netfilter for iptables failed"
fi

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
	    --snapshotter "$SNAPSHOTTER" load -i "$IMAGE_TAR" \
	    >"$LOG_DIR/nerdctl-load.log" 2>&1; then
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

echo "phase=wait-postgres"
if ! wait_for_healthy postgres 60; then
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" logs postgres 2>&1 || true
	die "postgres did not become healthy"
fi

echo "phase=create-table"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" exec -T postgres \
	    sh -c 'export PGPASSWORD=postgres; psql -U postgres -c "CREATE TABLE accounts (id INT PRIMARY KEY, balance INT); INSERT INTO accounts VALUES (1, 100), (2, 100);"' \
	    >"$LOG_DIR/create-table.log" 2>&1; then
	cat "$LOG_DIR/create-table.log" 2>/dev/null || true
	die "create table failed"
fi
cat "$LOG_DIR/create-table.log" 2>/dev/null || true

echo "phase=run-benchmarks"
for i in 0 1; do
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" exec -T postgres \
	    sh -c 'export PGPASSWORD=postgres; pgbench -U postgres -n -f /tmp/workload.sql -t 50 postgres' \
	    >"$LOG_DIR/pgbench-${i}.log" 2>&1 &
	PIDS="$PIDS $!"
done

for pid in $PIDS; do
	if ! wait "$pid"; then
		die "pgbench client $pid exited with non-zero status"
	fi
done

echo "phase=pgbench-results"
for i in 0 1; do
	echo "-- pgbench-${i}.log --"
	cat "$LOG_DIR/pgbench-${i}.log" 2>/dev/null || true
done

echo "phase=pg-dump"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" exec -T postgres \
	    sh -c 'export PGPASSWORD=postgres; pg_dump -U postgres --data-only --inserts postgres' \
	    >"$LOG_DIR/pg_dump.sql" 2>&1; then
	cat "$LOG_DIR/pg_dump.sql" 2>/dev/null || true
	die "pg_dump failed"
fi
echo "-- pg_dump.sql --"
cat "$LOG_DIR/pg_dump.sql"
echo "-- pg_dump.sql.sha256 --"
sha256sum "$LOG_DIR/pg_dump.sql"

echo "phase=pg-logs"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" exec -T postgres \
	    sh -c 'cat /var/lib/postgresql/data/log/*.log' \
	    >"$LOG_DIR/postgresql.log" 2>&1; then
	echo "-- postgresql.log.error --"
	cat "$LOG_DIR/postgresql.log" 2>/dev/null || true
	die "postgresql log extraction failed"
fi
echo "-- postgresql.log --"
cat "$LOG_DIR/postgresql.log" 2>/dev/null || true
echo "-- postgresql.log.sha256 --"
sha256sum "$LOG_DIR/postgresql.log"

echo "postgres-pgbench: success"
echo "========================================"

cleanup
exec /usr/local/bin/vmcall_exit 0
