#!/bin/sh
#
# build_test_layer.sh - Build a per-test XFS image
#
# Takes a directory of test files (must contain init.sh at the root)
# and packages them into a read-only XFS image suitable for exposing to the
# guest as a pmem-backed block device. The initramfs /init mounts this image
# at /test inside the Alpine VM, which then runs init.sh.
#
# Usage:
#   build_test_layer.sh <source-dir> [output-image]
#
# Arguments:
#   source-dir    Directory containing test files (must have init.sh)
#   output-image   Output image path (default: test-layer.xfs.img)
#
# The source-dir contents are placed at the root of the XFS image.
# init.sh must be present and will be exec'd by Alpine's inittab as:
#   /test/init.sh
#
# Requires: Docker (linux/amd64) with xfsprogs and loop-mount support.

set -e

SOURCE_DIR="${1}"
OUTPUT="${2:-test-layer.xfs.img}"
STAGING_DIR=""

cleanup() {
    if [ -n "${STAGING_DIR}" ] && [ -d "${STAGING_DIR}" ]; then
        chmod -R u+w "${STAGING_DIR}" 2>/dev/null || true
        rm -rf "${STAGING_DIR}"
    fi
}

trap cleanup EXIT INT TERM

if [ -z "${SOURCE_DIR}" ]; then
    echo "Usage: $0 <source-dir> [output-image]" >&2
    exit 1
fi

if [ ! -d "${SOURCE_DIR}" ]; then
    echo "Error: source directory '${SOURCE_DIR}' not found" >&2
    exit 1
fi

if [ ! -f "${SOURCE_DIR}/init.sh" ]; then
    echo "Error: '${SOURCE_DIR}/init.sh' not found" >&2
    echo "The source directory must contain an init.sh entrypoint." >&2
    exit 1
fi

if [ -f "${SOURCE_DIR}/prepare.sh" ] && [ ! -x "${SOURCE_DIR}/prepare.sh" ]; then
    echo "Error: '${SOURCE_DIR}/prepare.sh' exists but is not executable" >&2
    exit 1
fi

# Resolve to absolute paths before passing into Docker.
SOURCE_DIR="$(cd "${SOURCE_DIR}" && pwd)"
OUTPUT_DIR="$(cd "$(dirname "${OUTPUT}")" && pwd)"
OUTPUT_BASE="$(basename "${OUTPUT}")"
OUTPUT_ABS="${OUTPUT_DIR}/${OUTPUT_BASE}"
STAGING_DIR="$(mktemp -d "${TMPDIR:-/tmp}/dhyve-test-layer.XXXXXX")"

cp -R "${SOURCE_DIR}/." "${STAGING_DIR}/"
chmod +x "${STAGING_DIR}/init.sh"

echo "=== Building test layer XFS image ==="
echo "    Source:  ${SOURCE_DIR}"
echo "    Output:  ${OUTPUT_ABS}"
if [ -f "${STAGING_DIR}/prepare.sh" ]; then
    echo "--- Running test layer prepare.sh ---"
    chmod +x "${STAGING_DIR}/prepare.sh"
    "${STAGING_DIR}/prepare.sh"
    echo ""
fi

echo ""

SOURCE_SIZE_KB="$(du -sk "${STAGING_DIR}" | cut -f1)"
# Add 25% + 64MB padding for XFS metadata and block alignment.
IMAGE_SIZE_KB=$((SOURCE_SIZE_KB + SOURCE_SIZE_KB / 4 + 65536))
if [ "${IMAGE_SIZE_KB}" -lt 327680 ]; then
    IMAGE_SIZE_KB=327680
fi
# Round up to the next 4 KiB boundary so the image is page-aligned for bhyve.
IMAGE_SIZE_KB=$(((IMAGE_SIZE_KB + 3) / 4 * 4))

docker run --rm \
    --platform linux/amd64 \
    --privileged \
    -v "${STAGING_DIR}:/src:ro" \
    -v "${OUTPUT_DIR}:/out" \
    -e IMAGE_SIZE_KB="${IMAGE_SIZE_KB}" \
    alpine:3.21 \
    sh -c "
set -e

apk add --no-cache xfsprogs

echo '--- Packing test layer into XFS image ---'
dd if=/dev/zero of=/tmp/test-layer.xfs.img bs=1024 count=\${IMAGE_SIZE_KB}
mkfs.xfs -q -f -m reflink=0,rmapbt=0,inobtcount=0,bigtime=0 -i nrext64=0 -L test-layer /tmp/test-layer.xfs.img
mkdir -p /mnt/test-layer

# Ensure loop device nodes exist inside the container
if [ ! -e /dev/loop-control ]; then
    mknod /dev/loop-control c 10 237 || true
fi
if [ ! -e /dev/loop0 ]; then
    mknod /dev/loop0 b 7 0 || true
fi

mount -t xfs -o loop /tmp/test-layer.xfs.img /mnt/test-layer
cp -a /src/. /mnt/test-layer/
sync
umount /mnt/test-layer

echo '--- Copying image out ---'
cp /tmp/test-layer.xfs.img /out/${OUTPUT_BASE}
echo '--- Done ---'
ls -lh /out/${OUTPUT_BASE}
"

echo ""
echo "=== Test layer image built: ${OUTPUT_ABS} ==="
ls -lh "${OUTPUT_ABS}"
