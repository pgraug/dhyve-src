#!/bin/sh

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
BUILD_DIR=$(mktemp -d "${TMPDIR:-/tmp}/nerdctl-compose-network-build.XXXXXX")
IMAGE_NAME=dhyve/nerdctl-compose-network:latest

cleanup() {
	rm -rf "$BUILD_DIR"
}

trap cleanup EXIT INT TERM

rm -rf "$SCRIPT_DIR/bin" "$SCRIPT_DIR/rootfs" "$SCRIPT_DIR/usr" "$SCRIPT_DIR/cni"
rm -rf "$SCRIPT_DIR/container-image.tar"
mkdir -p "$SCRIPT_DIR/bin" "$SCRIPT_DIR/rootfs/usr/lib" "$SCRIPT_DIR/usr/lib" \
	"$SCRIPT_DIR/usr/sbin" "$SCRIPT_DIR/usr/lib/xtables" "$SCRIPT_DIR/cni/bin"

docker run --rm \
	--platform linux/amd64 \
	-v "$SCRIPT_DIR:/work" \
	alpine:3.21 \
	sh -c '
	set -eu
	echo "https://dl-cdn.alpinelinux.org/alpine/v3.21/community" \
		>> /etc/apk/repositories
	apk add --no-cache build-base musl-dev containerd containerd-ctr \
		nerdctl cni-plugins
	cc -static -O2 -Wall -Wextra -o /work/payload /work/container_payload.c
	strip /work/payload
	cp /usr/bin/containerd /work/bin/
	cp /usr/bin/containerd-shim-runc-v2 /work/bin/
	cp /usr/bin/nerdctl /work/bin/
	cp "$(command -v runc)" /work/bin/runc.real
	cp -a /usr/sbin/xtables-nft-multi /work/usr/sbin/
	ln -sf xtables-nft-multi /work/usr/sbin/iptables
	ln -sf xtables-nft-multi /work/usr/sbin/ip6tables
	cp -a /usr/lib/libmnl.so* /work/usr/lib/
	cp -a /usr/lib/libnftnl.so* /work/usr/lib/
	cp -a /usr/lib/libxtables.so* /work/usr/lib/
	cp -a /usr/lib/xtables/. /work/usr/lib/xtables/
	cp -L /usr/lib/libseccomp.so.2 /work/rootfs/usr/lib/libseccomp.so.2.5.5
	cp -a /usr/libexec/cni/. /work/cni/bin/
	chown -R "$(stat -c '%u:%g' /work)" /work/bin /work/cni /work/rootfs /work/usr /work/payload
	'

cat > "$SCRIPT_DIR/bin/runc" <<'EOF'
#!/bin/sh

export LD_LIBRARY_PATH=/test/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
exec /test/bin/runc.real "$@"
EOF
chmod +x "$SCRIPT_DIR/bin/runc"

cp "$SCRIPT_DIR/payload" "$SCRIPT_DIR/rootfs/payload"
ln -sf libseccomp.so.2.5.5 "$SCRIPT_DIR/rootfs/usr/lib/libseccomp.so.2"
ln -sf libseccomp.so.2.5.5 "$SCRIPT_DIR/usr/lib/libseccomp.so.2"
cp "$SCRIPT_DIR/rootfs/usr/lib/libseccomp.so.2.5.5" \
	"$SCRIPT_DIR/usr/lib/libseccomp.so.2.5.5"

mkdir -p \
	"$SCRIPT_DIR/rootfs/proc" \
	"$SCRIPT_DIR/rootfs/sys" \
	"$SCRIPT_DIR/rootfs/run" \
	"$SCRIPT_DIR/rootfs/tmp" \
	"$SCRIPT_DIR/rootfs/dev/pts" \
	"$SCRIPT_DIR/rootfs/dev/shm" \
	"$SCRIPT_DIR/rootfs/dev/mqueue"
chmod 1777 "$SCRIPT_DIR/rootfs/tmp" "$SCRIPT_DIR/rootfs/dev/shm"

mkdir -p "$BUILD_DIR/image"
cp "$SCRIPT_DIR/payload" "$BUILD_DIR/image/payload"
cat > "$BUILD_DIR/image/Dockerfile" <<'EOF'
FROM scratch
COPY payload /payload
ENTRYPOINT ["/payload"]
EOF

docker build --platform linux/amd64 -t "$IMAGE_NAME" "$BUILD_DIR/image" >/dev/null
docker save -o "$SCRIPT_DIR/container-image.tar" "$IMAGE_NAME"
docker image rm "$IMAGE_NAME" >/dev/null

rm -f "$SCRIPT_DIR/payload"
