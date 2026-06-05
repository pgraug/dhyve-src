#!/bin/sh

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)

if [ ! -f "$SCRIPT_DIR/compose.yaml" ]; then
	echo "Error: '$SCRIPT_DIR/compose.yaml' not found" >&2
	exit 1
fi

if [ ! -f "$SCRIPT_DIR/ready" ]; then
	echo "Error: '$SCRIPT_DIR/ready' not found" >&2
	exit 1
fi

if [ ! -d "$SCRIPT_DIR/images" ]; then
	echo "Error: '$SCRIPT_DIR/images' not found" >&2
	exit 1
fi

rm -rf "$SCRIPT_DIR/bin" "$SCRIPT_DIR/usr" "$SCRIPT_DIR/cni"
mkdir -p "$SCRIPT_DIR/bin" "$SCRIPT_DIR/usr/lib" "$SCRIPT_DIR/cni/bin"

docker run --rm \
	--platform linux/amd64 \
	-v "$SCRIPT_DIR:/work" \
	alpine:3.21 \
	sh -c '
	set -eu
	echo "https://dl-cdn.alpinelinux.org/alpine/v3.21/community" \
		>> /etc/apk/repositories
	apk add --no-cache containerd containerd-ctr nerdctl cni-plugins
	cp /usr/bin/containerd /work/bin/
	cp /usr/bin/containerd-shim-runc-v2 /work/bin/
	cp /usr/bin/nerdctl /work/bin/
	cp "$(command -v runc)" /work/bin/runc.real
	cp -L /usr/lib/libseccomp.so.2 /work/usr/lib/libseccomp.so.2.5.5
	cp -a /usr/libexec/cni/. /work/cni/bin/
	chown -R "$(stat -c '%u:%g' /work)" /work/bin /work/usr /work/cni
	'

cat > "$SCRIPT_DIR/bin/runc" <<'EOF'
#!/bin/sh

export LD_LIBRARY_PATH=/test/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
exec /test/bin/runc.real "$@"
EOF
chmod +x "$SCRIPT_DIR/bin/runc"

ln -sf libseccomp.so.2.5.5 "$SCRIPT_DIR/usr/lib/libseccomp.so.2"
