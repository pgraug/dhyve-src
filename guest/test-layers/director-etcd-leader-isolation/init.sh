#!/bin/sh

set -eu

WORKDIR=/tmp/director-etcd-leader-isolation
ROOT_DIR="$WORKDIR/root"
STATE_DIR=/run/containerd
LOG_DIR="$WORKDIR/logs"
TRANSCRIPT="$WORKDIR/transcript.txt"
CONTAINERD_CONFIG="$WORKDIR/containerd.toml"
BIN_DIR=/test/bin
IMAGE_TAR=/test/container-image.tar
IMAGE_PIN=/test/image-pin.txt
ADDRESS="$STATE_DIR/containerd.sock"
NAMESPACE=dhyve-test
CONTAINERD="$BIN_DIR/containerd"
NERDCTL="$BIN_DIR/nerdctl"
SHIM_V2="$BIN_DIR/containerd-shim-runc-v2"
RUNC_REAL="$BIN_DIR/runc.real"
RUNC_WRAPPER="$BIN_DIR/runc"
COMPOSE_FILE=/test/compose.yaml
NETCONFPATH=/etc/cni/net.d
NETWORK_NAME=dhyve-etcd
NETWORK_SUBNET=10.43.0.0/24
NETWORK_GATEWAY=10.43.0.1
SNAPSHOTTER=native
ENDPOINTS=http://etcd1:2379,http://etcd2:2379,http://etcd3:2379
CONTAINERD_PID=""
LEADER_NAME=""
LEADER_PEER=""
LEADER_CLIENT=""
LEADER_TERM=""
FOLLOWER_CLIENTS=""
INITIAL_LEADER_NAME=""
INITIAL_LEADER_PEER=""
INITIAL_LEADER_CLIENT=""
INITIAL_LEADER_TERM=""
INITIAL_FOLLOWER_CLIENTS=""
SURVIVING_CLIENTS=""

die() {
	echo "director-etcd-leader-isolation: ERROR: $*"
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

run_etcdctl() {
	container="$1"
	shift
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" exec "$container" \
	    /usr/local/bin/etcdctl --endpoints "$ENDPOINTS" "$@"
}

capture_endpoint_status() {
	outfile="$1"
	if ! run_etcdctl etcd1 endpoint status --cluster -w simple > "$outfile" \
	    2>"$outfile.err"; then
		return 1
	fi
}

capture_member_list() {
	outfile="$1"
	if ! run_etcdctl etcd1 member list -w simple > "$outfile" 2>"$outfile.err"; then
		return 1
	fi
}

wait_for_stable_leader() {
	max_loops="$1"
	prefix="$2"
	last_leader=""
	stable=0
	count=0

	while [ "$count" -lt "$max_loops" ]; do
		if ! capture_endpoint_status "$WORKDIR/$prefix.endpoint-status"; then
			count=$((count + 1))
			sleep 1
			continue
		fi
		if ! capture_member_list "$WORKDIR/$prefix.member-list"; then
			count=$((count + 1))
			sleep 1
			continue
		fi

		line_count=$(grep -c '^http://' "$WORKDIR/$prefix.endpoint-status" || true)
		leader_line=$(grep ', true,' "$WORKDIR/$prefix.endpoint-status" || true)
		if [ "$line_count" -eq 3 ] && [ -n "$leader_line" ]; then
			leader_count=$(grep -c ', true,' "$WORKDIR/$prefix.endpoint-status" || true)
			leader_name=$(printf '%s\n' "$leader_line" | awk -F', ' '{print $1}' | sed 's#http://##; s#:2379##')
			if [ "$leader_count" -eq 1 ] && [ -n "$leader_name" ]; then
				if [ "$leader_name" = "$last_leader" ]; then
					stable=$((stable + 1))
				else
					stable=1
					last_leader="$leader_name"
				fi
				if [ "$stable" -ge 3 ]; then
					return 0
				fi
			fi
		fi
		count=$((count + 1))
		sleep 1
	done

	return 1
}

record_cluster_summary() {
	label="$1"
	status_file="$WORKDIR/$label.endpoint-status"
	member_file="$WORKDIR/$label.member-list"

	echo "phase=$label"
	echo "-- ${label}.endpoint-status --"
	cat "$status_file"
	echo "-- ${label}.member-list --"
	cat "$member_file"

	leader_line=$(grep ', true,' "$status_file")
	LEADER_NAME=$(printf '%s\n' "$leader_line" | awk -F', ' '{print $1}' | sed 's#http://##; s#:2379##')
	LEADER_TERM=$(printf '%s\n' "$leader_line" | awk -F', ' '{print $11}')
	LEADER_CLIENT=$(printf '%s\n' "$leader_line" | awk -F', ' '{print $1}')
	LEADER_PEER=$(grep ", started, ${LEADER_NAME}," "$member_file" | awk -F', ' '{print $4}')
	FOLLOWER_CLIENTS=$(awk -F', ' -v leader="$LEADER_CLIENT" '$1 != leader {print $1}' "$status_file" | paste -sd, -)

	echo "summary.${label}.leader=${LEADER_NAME}"
	echo "summary.${label}.leader_term=${LEADER_TERM}"
	echo "summary.${label}.leader_client=${LEADER_CLIENT}"
	echo "summary.${label}.leader_peer=${LEADER_PEER}"
	echo "summary.${label}.followers=${FOLLOWER_CLIENTS}"
}

put_and_get() {
	container="$1"
	label="$2"
	endpoints="$3"
	key="$4"
	value="$5"

	put_out="$WORKDIR/${label}.put"
	get_out="$WORKDIR/${label}.get"

	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" exec "$container" \
	    /usr/local/bin/etcdctl --endpoints "$endpoints" put "$key" "$value" \
	    > "$put_out"
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" exec "$container" \
	    /usr/local/bin/etcdctl --endpoints "$endpoints" get "$key" \
	    > "$get_out"

	echo "operation.${label}.container=${container}"
	echo "operation.${label}.endpoints=${endpoints}"
	echo "operation.${label}.put.key=${key}"
	echo "operation.${label}.put.value=${value}"
	echo "-- ${label}.put --"
	cat "$put_out"
	echo "-- ${label}.get --"
	cat "$get_out"
}

log_transcript_section() {
	outfile="$1"
	shift
	"$@" >"$outfile"
	cat "$outfile"
	cat "$outfile" >>"$TRANSCRIPT"
}

record_final_result() {
	echo "phase=result"
	echo "result.initial_leader=${INITIAL_LEADER_NAME}"
	echo "result.initial_leader_term=${INITIAL_LEADER_TERM}"
	echo "result.initial_leader_client=${INITIAL_LEADER_CLIENT}"
	echo "result.initial_leader_peer=${INITIAL_LEADER_PEER}"
	echo "result.initial_followers=${INITIAL_FOLLOWER_CLIENTS}"
	echo "result.after_leader=${LEADER_NAME}"
	echo "result.after_leader_term=${LEADER_TERM}"
	echo "result.after_leader_client=${LEADER_CLIENT}"
	echo "result.after_leader_peer=${LEADER_PEER}"
	echo "result.after_followers=${FOLLOWER_CLIENTS}"
	echo "result.surviving_clients=${SURVIVING_CLIENTS}"
}

print_uart_result_summary() {
	echo "result.summary leader ${INITIAL_LEADER_NAME}/${INITIAL_LEADER_TERM} -> ${LEADER_NAME}/${LEADER_TERM}"
	echo "result.summary majority ${INITIAL_FOLLOWER_CLIENTS} -> ${SURVIVING_CLIENTS}"
}

dump_compose_state() {
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" ps -a \
	    >"$LOG_DIR/compose-ps.log" 2>&1 || true
	echo "-- compose-ps.log --"
	cat "$LOG_DIR/compose-ps.log" 2>/dev/null || true
}

dump_network_state() {
	"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" network inspect "$NETWORK_NAME" \
	    >"$LOG_DIR/network-inspect.log" 2>&1 || true
	echo "-- network-inspect.log --"
	cat "$LOG_DIR/network-inspect.log" 2>/dev/null || true
	for service in etcd1 etcd2 etcd3; do
		"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter "$SNAPSHOTTER" inspect "$service" \
		    >"$LOG_DIR/${service}.inspect.log" 2>&1 || true
		echo "-- ${service}.inspect.log --"
		cat "$LOG_DIR/${service}.inspect.log" 2>/dev/null || true
	done
}

dump_service_logs() {
	for service in etcd1 etcd2 etcd3; do
		log_file="$LOG_DIR/${service}.log"
		"$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" logs "$service" \
		    >"$log_file" 2>&1 || true
		echo "-- ${service}.log --"
		cat "$log_file" 2>/dev/null || true
	done
}

dump_containerd_log() {
	echo "-- containerd.log --"
	cat "$LOG_DIR/containerd.log" 2>/dev/null || true
}

apply_partition() {
	[ -n "$LEADER_NAME" ] || die "missing leader before partition"

	leader_ip=$("$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' \
	    "$LEADER_NAME")
	[ -n "$leader_ip" ] || die "failed to resolve leader IP"

	echo "partition.leader=${LEADER_NAME}"
	echo "partition.leader_ip=${leader_ip}"
	echo "partition.rules=peer-port-2380-drop"

	iptables -S > "$WORKDIR/iptables-before"
	echo "-- iptables.before --"
	cat "$WORKDIR/iptables-before"

	for service in etcd1 etcd2 etcd3; do
		if [ "$service" = "$LEADER_NAME" ]; then
			continue
		fi
		peer_ip=$("$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
		    --snapshotter "$SNAPSHOTTER" inspect --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' \
		    "$service")
		[ -n "$peer_ip" ] || die "failed to resolve peer IP for $service"
		echo "partition.peer=${service} ip=${peer_ip}"
		iptables -I FORWARD 1 -s "$leader_ip" -d "$peer_ip" -p tcp --dport 2380 -j DROP
		iptables -I FORWARD 1 -s "$peer_ip" -d "$leader_ip" -p tcp --dport 2380 -j DROP
		iptables -I FORWARD 1 -s "$leader_ip" -d "$peer_ip" -p tcp --sport 2380 -j DROP
		iptables -I FORWARD 1 -s "$peer_ip" -d "$leader_ip" -p tcp --sport 2380 -j DROP
	done

	iptables -S > "$WORKDIR/iptables-after"
	echo "-- iptables.after --"
	cat "$WORKDIR/iptables-after"
}

mkdir -p "$ROOT_DIR" "$STATE_DIR" "$LOG_DIR" "$NETCONFPATH"

cat >"$CONTAINERD_CONFIG" <<EOF
version = 3
disabled_plugins = ["io.containerd.grpc.v1.cri"]

[plugins.'io.containerd.cri.v1.runtime'.containerd.runtimes.runc.options]
  BinaryName = '$RUNC_WRAPPER'
EOF

cat >"$NETCONFPATH/10-dhyve-etcd.conflist" <<EOF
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
echo "DHYVE TEST LAYER: director-etcd-leader-isolation"
echo "========================================"
echo "workdir=$WORKDIR"
echo "image=$IMAGE_TAR"
echo "image_pin=$(cat "$IMAGE_PIN")"
echo "endpoints=$ENDPOINTS"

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
	dump_containerd_log
	die "nerdctl load failed"
fi
cat "$LOG_DIR/nerdctl-load.log" 2>/dev/null || true

echo "phase=compose-up"
if ! "$NERDCTL" --address "$ADDRESS" --namespace "$NAMESPACE" \
	    --snapshotter "$SNAPSHOTTER" compose -f "$COMPOSE_FILE" up -d \
	    >"$LOG_DIR/nerdctl-compose-up.log" 2>&1; then
	cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true
	dump_compose_state
	dump_network_state
	dump_containerd_log
	die "nerdctl compose up failed"
fi
cat "$LOG_DIR/nerdctl-compose-up.log" 2>/dev/null || true

echo "director-etcd-leader-isolation: signalling ready"
/usr/local/bin/vmcall_probe ready 1 0

echo "phase=initial-election"
if ! wait_for_stable_leader 60 initial; then
	dump_compose_state
	dump_network_state
	dump_service_logs
	die "cluster did not stabilize after startup"
fi
log_transcript_section "$WORKDIR/initial.summary" record_cluster_summary initial
INITIAL_LEADER_NAME="$LEADER_NAME"
INITIAL_LEADER_TERM="$LEADER_TERM"
INITIAL_LEADER_CLIENT="$LEADER_CLIENT"
INITIAL_LEADER_PEER="$LEADER_PEER"
INITIAL_FOLLOWER_CLIENTS="$FOLLOWER_CLIENTS"

echo "phase=smoke-before"
log_transcript_section "$WORKDIR/before.operation" put_and_get "$LEADER_NAME" before "$ENDPOINTS" /dhyve/etcd/smoke-before value-000

echo "phase=partition-leader"
log_transcript_section "$WORKDIR/partition.log" apply_partition

echo "phase=reelection"
if ! wait_for_stable_leader 60 after; then
	dump_compose_state
	dump_network_state
	dump_service_logs
	die "cluster did not elect a new leader after partition"
fi
log_transcript_section "$WORKDIR/after.summary" record_cluster_summary after

if [ "$LEADER_NAME" = "" ]; then
	die "missing leader after re-election"
fi
if [ "$FOLLOWER_CLIENTS" = "" ]; then
	die "missing surviving majority endpoints"
fi
if [ "$LEADER_NAME" = "$INITIAL_LEADER_NAME" ]; then
	die "leader did not change after partition"
fi
SURVIVING_CLIENTS=$(awk -F, -v isolated="$INITIAL_LEADER_CLIENT" \
	'{for (i = 1; i <= NF; i++) if ($i != isolated) print $i}' <<EOF | paste -sd, -
$LEADER_CLIENT
$FOLLOWER_CLIENTS
EOF
)
if [ "$SURVIVING_CLIENTS" = "" ]; then
	die "missing post-partition majority endpoints"
fi

echo "phase=smoke-after"
log_transcript_section "$WORKDIR/after.operation" put_and_get "$LEADER_NAME" after "$SURVIVING_CLIENTS" /dhyve/etcd/smoke-after value-001

log_transcript_section "$WORKDIR/result.summary" record_final_result
print_uart_result_summary

sha256=$(sha256sum "$TRANSCRIPT" | awk '{print $1}')
echo "transcript.sha256=$sha256"

echo "phase=service-logs"
dump_service_logs

echo "director-etcd-leader-isolation: workload complete"
/usr/local/bin/vmcall_probe stop 2 0

echo "director-etcd-leader-isolation: success"
echo "========================================"

cleanup
exec /usr/local/bin/vmcall_exit 0
