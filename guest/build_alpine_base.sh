#!/bin/sh
#
# build_alpine_base.sh - Build the Alpine Linux base disk image
#
# Creates an ext4 image containing Alpine Linux 3.21 minirootfs.
# The image is passed to bhyve as /dev/vda (read-only virtio-blk disk).
#
# Uses dhyve-build Docker image (Debian + e2fsprogs) so mkfs.ext4 is
# available.  Alpine rootfs is exported from alpine:3.21 via
# "docker export" and unpacked into the ext4 image.
#
# Usage:
#   build_alpine_base.sh [output-img]
#
# Output:
#   alpine-base.img (default) — ext4 disk image, ~256MB
#
# The image /etc/inittab is patched to run /test/init.sh directly via
# bare busybox init (no OpenRC) for fast, deterministic boot.

set -e

ALPINE_VERSION="3.21"
IMAGE_SIZE_MB=256
OUTPUT="${1:-alpine-base.img}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

echo "=== Building Alpine base image (Alpine ${ALPINE_VERSION}, ${IMAGE_SIZE_MB}MB) ==="
echo "    Output: ${OUTPUT}"
echo ""

# Step 1: Export the Alpine filesystem from a container to a tar file.
echo "--- Exporting Alpine ${ALPINE_VERSION} filesystem via docker export ---"
ALPINE_CONTAINER=$(docker create --platform linux/amd64 "alpine:${ALPINE_VERSION}" /bin/true)
docker export "${ALPINE_CONTAINER}" -o "${SCRIPT_DIR}/alpine-rootfs.tar"
docker rm "${ALPINE_CONTAINER}" >/dev/null

echo "    Exported to alpine-rootfs.tar ($(du -sh "${SCRIPT_DIR}/alpine-rootfs.tar" | cut -f1))"

# Step 2: Build the ext4 image inside dhyve-build (which has mkfs.ext4).
OUTPUT_BASENAME="$(basename "${OUTPUT}")"
docker run --rm \
    --platform linux/amd64 \
    --privileged \
    -v "${SCRIPT_DIR}:/out" \
    dhyve-build:latest \
    sh -c "
set -e

IMAGE_SIZE_MB=${IMAGE_SIZE_MB}
OUTPUT_IMG=/out/${OUTPUT_BASENAME}

echo '--- Building VMCALL helper utilities ---'
gcc -static -O2 -o /tmp/vmcall_exit /out/vmcall_exit.c
gcc -static -O2 -o /tmp/vmcall_probe /out/vmcall_probe.c
gcc -static -O2 -o /tmp/debug-agent /out/debug-agent.c
strip /tmp/vmcall_exit
strip /tmp/vmcall_probe
strip /tmp/debug-agent

echo '--- Creating ext4 image ---'
dd if=/dev/zero of=/tmp/alpine-base.img bs=1M count=\${IMAGE_SIZE_MB}
mkfs.ext4 -L alpine-base -m 0 /tmp/alpine-base.img

echo '--- Mounting image and unpacking Alpine rootfs ---'
mkdir -p /mnt/alpine
mount -o loop /tmp/alpine-base.img /mnt/alpine

# Recreate essential empty dirs that are excluded from the export tar.
mkdir -p /mnt/alpine/proc /mnt/alpine/sys /mnt/alpine/dev /mnt/alpine/run /mnt/alpine/tmp
chmod 1777 /mnt/alpine/tmp

# Unpack (skip ./dev entries to avoid mknod errors in non-privileged layers).
tar -x --exclude='./dev/*' -f /out/alpine-rootfs.tar -C /mnt/alpine

# Create /test mount point for the test layer disk (/dev/vdb).
mkdir -p /mnt/alpine/test

# Install VMCALL helpers so test scripts can control the VM.
mkdir -p /mnt/alpine/usr/local/bin
cp /tmp/vmcall_exit /mnt/alpine/usr/local/bin/vmcall_exit
cp /tmp/vmcall_probe /mnt/alpine/usr/local/bin/vmcall_probe
cp /tmp/debug-agent /mnt/alpine/usr/local/bin/debug-agent
chmod 755 /mnt/alpine/usr/local/bin/vmcall_exit
chmod 755 /mnt/alpine/usr/local/bin/vmcall_probe
chmod 755 /mnt/alpine/usr/local/bin/debug-agent

echo '--- Patching /etc/inittab for bare busybox init ---'
cat > /mnt/alpine/etc/inittab << 'INITTAB'
# /etc/inittab - patched by build_alpine_base.sh for dhyve
# Bare busybox init: no OpenRC, fast deterministic boot.
::sysinit:/bin/mount -t proc proc /proc
::sysinit:/bin/mount -t sysfs sysfs /sys
::sysinit:/bin/hostname -F /etc/hostname
console::once:/test/init.sh
::shutdown:/sbin/halt
INITTAB

echo '--- Unmounting ---'
umount /mnt/alpine

echo '--- Copying image out ---'
cp /tmp/alpine-base.img \"\${OUTPUT_IMG}\"
echo '--- Done ---'
ls -lh \"\${OUTPUT_IMG}\"
"

# Clean up the temporary tar file.
rm -f "${SCRIPT_DIR}/alpine-rootfs.tar"

echo ""
echo "=== Alpine base image built: ${OUTPUT} ==="
ls -lh "${OUTPUT}"
