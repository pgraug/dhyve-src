#!/bin/sh
#
# init.sh - Run Valthree cluster inside dhyve guest using runc bundles
#

set -eu

RUNC="/test/bin/runc"
BUNDLE_DIR="/test/bundles"
RUN_DIR="/run/runc"
LOG_DIR="/tmp/valthree-logs"

die() {
	echo "valthree: ERROR: $*"
	cleanup
	exec /usr/local/bin/vmcall_exit 1
}

cleanup() {
	for name in workload valthree0 valthree1 valthree2 minio; do
		"$RUNC" --root "$RUN_DIR" kill "$name" TERM 2>/dev/null || true
		"$RUNC" --root "$RUN_DIR" delete "$name" --force 2>/dev/null || true
	done
}

# --- Setup ---
mkdir -p /usr/lib
if [ -f /test/usr/lib/libseccomp.so.2.5.5 ]; then
	cp -f /test/usr/lib/libseccomp.so.2.5.5 /usr/lib/
	ln -sf libseccomp.so.2.5.5 /usr/lib/libseccomp.so.2
fi

mkdir -p /sys/fs/cgroup
if ! grep -q ' /sys/fs/cgroup ' /proc/mounts; then
	mount -t cgroup2 none /sys/fs/cgroup 2>/dev/null || true
fi

mkdir -p "$RUN_DIR" "$LOG_DIR"

# Writable tmpfs for container data
mkdir -p /tmp/minio-data /tmp/workload-logs
mount -t tmpfs -o size=100M tmpfs /tmp/minio-data 2>/dev/null || true
mount -t tmpfs -o size=100M tmpfs /tmp/workload-logs 2>/dev/null || true

echo "========================================"
echo "DHYVE TEST LAYER: valthree (runc mode)"
echo "========================================"

# --- Start services ---
start_container() {
	name="$1"
	bundle="$2"
	shift 2
	echo "phase=start-$name"
	# Copy config.json to /tmp so runc can write state files
	mkdir -p "/tmp/runc-$name"
	cp "$bundle/config.json" "/tmp/runc-$name/config.json"
	# runc requires rootfs to be a real directory, not a symlink
	real_rootfs=$(readlink -f "$bundle/rootfs")
	sed -i "s|\"path\": \"rootfs\"|\"path\": \"$real_rootfs\"|" \
		"/tmp/runc-$name/config.json"
	"$RUNC" --root "$RUN_DIR" run -d \
		--bundle "/tmp/runc-$name" "$name" \
		>"$LOG_DIR/$name.log" 2>&1 || die "runc run $name failed"
}

start_container "minio" "$BUNDLE_DIR/minio"
sleep 1

start_container "valthree0" "$BUNDLE_DIR/valthree0"
start_container "valthree1" "$BUNDLE_DIR/valthree1"
start_container "valthree2" "$BUNDLE_DIR/valthree2"

# Wait for services to be ready
echo "phase=wait-ready"
sleep 2

# --- Run workload ---
echo "phase=workload"
mkdir -p "/tmp/runc-workload"
cp "$BUNDLE_DIR/workload/config.json" "/tmp/runc-workload/config.json"
real_rootfs=$(readlink -f "$BUNDLE_DIR/workload/rootfs")
sed -i "s|\"path\": \"rootfs\"|\"path\": \"$real_rootfs\"|" \
	"/tmp/runc-workload/config.json"

"$RUNC" --root "$RUN_DIR" run \
	--bundle "/tmp/runc-workload" workload \
	>"$LOG_DIR/workload.log" 2>&1 &
WORKLOAD_PID=$!

sleep 30

kill "$WORKLOAD_PID" 2>/dev/null || true
wait "$WORKLOAD_PID" 2>/dev/null || true

# --- Cleanup ---
cleanup

echo "valthree: success"
echo "========================================"
exec /usr/local/bin/vmcall_exit 0
