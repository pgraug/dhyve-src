#!/bin/sh
#
# prepare.sh - Build valthree container images and extract runc bundles
#

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
VALTHREE_DIR="../valthree"

rm -rf "$SCRIPT_DIR/bin" "$SCRIPT_DIR/bundles" "$SCRIPT_DIR/usr" 2>/dev/null || \
	docker run --rm -v "$SCRIPT_DIR:/work" alpine:3.21 rm -rf /work/bin /work/bundles /work/usr
mkdir -p "$SCRIPT_DIR/bin" "$SCRIPT_DIR/usr/lib"

# Build valthree image from source
echo "Building valthree image..."
docker build --platform linux/amd64 -f "$VALTHREE_DIR/Dockerfile.valthree" -t valthree:latest "$VALTHREE_DIR"

# Pull minio image
echo "Pulling minio image..."
docker pull --platform linux/amd64 minio/minio:RELEASE.2025-07-23T15-54-02Z

# Helper: extract a Docker image to a shared rootfs directory
extract_rootfs() {
	local image="$1"
	local out_dir="$2"
	echo "Extracting $image -> $out_dir ..."
	mkdir -p "$out_dir/rootfs"
	local cid
	cid=$(docker create --platform linux/amd64 "$image")
	docker export "$cid" | tar xf - --no-same-owner --no-same-permissions -C "$out_dir/rootfs"
	find "$out_dir/rootfs" -type f ! -perm -444 -exec chmod +r {} +
	docker inspect "$cid" --format='{{json .Config}}' > "$out_dir/image-config.json"
	docker rm "$cid"
}

# Extract shared rootfs directories
extract_rootfs "valthree:latest" "$SCRIPT_DIR/bundles/valthree-rootfs"
extract_rootfs "minio/minio:RELEASE.2025-07-23T15-54-02Z" "$SCRIPT_DIR/bundles/minio-rootfs"

# Ensure mount-point directories exist in the rootfs
mkdir -p "$SCRIPT_DIR/bundles/valthree-rootfs/rootfs/var/log/valthree/workload"
mkdir -p "$SCRIPT_DIR/bundles/minio-rootfs/rootfs/data"

# Create service bundles (symlink to shared rootfs)
for svc in valthree0 valthree1 valthree2 workload; do
	mkdir -p "$SCRIPT_DIR/bundles/$svc"
	ln -s ../valthree-rootfs/rootfs "$SCRIPT_DIR/bundles/$svc/rootfs"
done
mkdir -p "$SCRIPT_DIR/bundles/minio"
ln -s ../minio-rootfs/rootfs "$SCRIPT_DIR/bundles/minio/rootfs"

# Generate runc config.json for each service
GEN="$SCRIPT_DIR/gen-runc-config.py"

python3 "$GEN" \
	--bundle "$SCRIPT_DIR/bundles/valthree-rootfs" \
	--hostname "valthree0" \
	--args '["/usr/local/bin/valthree","serve","-v","--json","--addr",":6379","--s3-addr","http://127.0.0.1:9000"]' \
	--out "$SCRIPT_DIR/bundles/valthree0/config.json"

python3 "$GEN" \
	--bundle "$SCRIPT_DIR/bundles/valthree-rootfs" \
	--hostname "valthree1" \
	--args '["/usr/local/bin/valthree","serve","-v","--json","--addr",":6380","--s3-addr","http://127.0.0.1:9000"]' \
	--out "$SCRIPT_DIR/bundles/valthree1/config.json"

python3 "$GEN" \
	--bundle "$SCRIPT_DIR/bundles/valthree-rootfs" \
	--hostname "valthree2" \
	--args '["/usr/local/bin/valthree","serve","-v","--json","--addr",":6381","--s3-addr","http://127.0.0.1:9000"]' \
	--out "$SCRIPT_DIR/bundles/valthree2/config.json"

python3 "$GEN" \
	--bundle "$SCRIPT_DIR/bundles/valthree-rootfs" \
	--hostname "workload" \
	--args '["/usr/local/bin/valthree","workload","-v","--json","--addrs","127.0.0.1:6379,127.0.0.1:6380,127.0.0.1:6381","--artifacts","/var/log/valthree/workload"]' \
	--mount "/tmp/workload-logs:/var/log/valthree/workload" \
	--out "$SCRIPT_DIR/bundles/workload/config.json"

python3 "$GEN" \
	--bundle "$SCRIPT_DIR/bundles/minio-rootfs" \
	--hostname "minio" \
	--args '["/usr/bin/minio","server","/data","--console-address",":9001"]' \
	--mount "/tmp/minio-data:/data" \
	--out "$SCRIPT_DIR/bundles/minio/config.json"

# Get runc binary from Alpine
echo "Extracting runc binary..."
	docker run --rm \
		--platform linux/amd64 \
		-v "$SCRIPT_DIR:/work" \
		alpine:3.21 \
		sh -c '
		apk add --no-cache runc
		cp "$(command -v runc)" /work/bin/runc
		chown -R "$(stat -c "%u:%g" /work)" /work/bin/runc
		'

# Get libseccomp (required by runc)
echo "Extracting libseccomp..."
	docker run --rm \
		--platform linux/amd64 \
		-v "$SCRIPT_DIR:/work" \
		alpine:3.21 \
		sh -c '
		apk add --no-cache libseccomp
		cp -L /usr/lib/libseccomp.so.2 /work/usr/lib/libseccomp.so.2.5.5
		chown -R "$(stat -c "%u:%g" /work)" /work/usr/lib/libseccomp.so.2.5.5
		'

ln -sf libseccomp.so.2.5.5 "$SCRIPT_DIR/usr/lib/libseccomp.so.2"

echo "prepare.sh complete"
