#!/bin/sh
#
# build_live_image.sh - Build the Alpine live image artifacts for dhyve
#
# Produces three files used by dhyve to boot an Alpine guest:
#
#   vmlinuz-dhyve      Linux kernel image (from linux-dhyve APK)
#   initramfs-dhyve       Initramfs with pmem/xfs modules + custom /init
#   alpine-base.xfs.img   Alpine Linux rootfs as a read-only XFS image
#
# bhyve boots the kernel directly (Linux direct-boot protocol), passing
# the initramfs. The initramfs /init mounts alpine-base.xfs.img as an overlay
# lower layer, then hands off to Alpine's busybox init.
#
# Prerequisites:
#   - Docker (linux/amd64 support required)
#   - linux-dhyve APK built by build_kernel.sh (in ./kernel/packages/)
#
# Usage:
#   ./build_live_image.sh [output-dir]
#
# Arguments:
#   output-dir   Directory to write artifacts (default: current directory)
#
# Output files (in output-dir):
#   vmlinuz-dhyve
#   initramfs-dhyve
#   alpine-base.xfs.img
#

set -e

ALPINE_VERSION="3.21"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PKG_DIR="$SCRIPT_DIR/kernel/packages"
OUTPUT_DIR="${1:-$SCRIPT_DIR}"
BUILDER_IMAGE="alpine:${ALPINE_VERSION}"

echo "=== Building Alpine live image for dhyve ==="
echo "    Alpine:    ${ALPINE_VERSION}"
echo "    Packages:  ${PKG_DIR}"
echo "    Output:    ${OUTPUT_DIR}"
echo ""

# Verify kernel packages exist.
# abuild nests output under $REPODEST/<user>/x86_64/ so search recursively.
APK_PATH=$(find "$PKG_DIR" -name "linux-dhyve-*.apk" 2>/dev/null | head -1)
if [ -z "$APK_PATH" ]; then
    echo "ERROR: No linux-dhyve APK found under $PKG_DIR/"
    echo "Run ./build_kernel.sh first to build the linux-dhyve APK."
    exit 1
fi
echo "    APK:       ${APK_PATH}"
echo ""

mkdir -p "$OUTPUT_DIR"

docker run --rm \
    --platform linux/amd64 \
    --privileged \
    -e ALPINE_VERSION="${ALPINE_VERSION}" \
    -v "${SCRIPT_DIR}:/src:ro" \
	-v /dev:/dev \
    -v "${PKG_DIR}:/packages:ro" \
    -v "${OUTPUT_DIR}:/out" \
    "${BUILDER_IMAGE}" \
    sh /src/build_live_image_inside.sh

echo ""
echo "=== Live image build complete ==="
echo ""
echo "Artifacts in ${OUTPUT_DIR}:"
ls -lh \
    "${OUTPUT_DIR}/vmlinuz-dhyve" \
    "${OUTPUT_DIR}/System.map-dhyve" \
    "${OUTPUT_DIR}/initramfs-dhyve" \
    "${OUTPUT_DIR}/alpine-base.xfs.img" \
    2>/dev/null || true
