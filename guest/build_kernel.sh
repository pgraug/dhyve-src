#!/bin/sh
#
# build_kernel.sh - Build the linux-dhyve kernel APK using abuild in Docker
#
# Runs Alpine's abuild toolchain inside an alpine:3.21 Docker container to
# build the linux-dhyve kernel package. The output APKs are placed in
# ./kernel/packages/.
#
# Build artefacts are cached in named Docker volumes so that incremental
# rebuilds (e.g. config-only changes) reuse existing compiled objects and
# finish in minutes rather than hours.
#
# Cache volumes (created automatically on first run):
#   dhyve-kernel-build      - compiled kernel objects (BUILDDIR / srcdir)
#   dhyve-kernel-distfiles  - downloaded source tarballs (/var/cache/distfiles)
#   dhyve-kernel-apk-cache  - Alpine package downloads (/var/cache/apk)
#
# This is a slow step (~1-2 hours) on a cold cache. Subsequent runs with only
# config changes take ~5-15 minutes. The output APKs should be committed or
# cached; you only need to re-run this when:
#   - The kernel version changes
#   - Any patch changes
#   - The config fragment changes (dhyve.config)
#
# Usage:
#   ./build_kernel.sh [--clean]
#
# Options:
#   --clean    Wipe the build cache volumes and rebuild from scratch.
#              Does NOT wipe the distfiles or APK package caches.
#
# Output:
#   kernel/packages/x86_64/linux-dhyve-<ver>-r0.apk
#   kernel/packages/x86_64/linux-dhyve-dev-<ver>-r0.apk
#   kernel/packages/x86_64/APKINDEX.tar.gz
#   kernel/artifacts/<abi-release>/arch/x86/boot/compressed/vmlinux
#   kernel/artifacts/<abi-release>/arch/x86/boot/compressed/head_64.o
#   kernel/artifacts/<abi-release>/arch/x86/boot/compressed/misc.o
#

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
KERNEL_DIR="$SCRIPT_DIR/kernel"
PKG_DIR="$KERNEL_DIR/linux-dhyve"
OUT_DIR="$KERNEL_DIR/packages"
ARTIFACT_DIR="$KERNEL_DIR/artifacts"
ALPINE_VERSION="3.21"
BUILDER_IMAGE="alpine:${ALPINE_VERSION}"

# Named Docker volumes for incremental build caching
VOL_BUILD="dhyve-kernel-build"
VOL_DISTFILES="dhyve-kernel-distfiles"
VOL_APK_CACHE="dhyve-kernel-apk-cache"

DO_CLEAN=0
while [ $# -gt 0 ]; do
    case "$1" in
        --clean) DO_CLEAN=1 ;;
        *) echo "Unknown option: $1"; exit 1 ;;
    esac
    shift
done

# Ensure cache volumes exist (no-op if already present)
for vol in "$VOL_BUILD" "$VOL_DISTFILES" "$VOL_APK_CACHE"; do
    docker volume inspect "$vol" >/dev/null 2>&1 || docker volume create "$vol"
done

if [ "$DO_CLEAN" -eq 1 ]; then
    echo "=== Cleaning kernel build cache and output packages ==="
    # Wipe the compiled object tree so the next run is a full rebuild.
    # Distfiles and APK package caches are intentionally preserved.
    docker run --rm \
        -v "${VOL_BUILD}:/build-cache" \
        alpine:3.21 \
        sh -c "rm -rf /build-cache/*"
    rm -rf "$OUT_DIR"
    rm -rf "$ARTIFACT_DIR"
fi

mkdir -p "$OUT_DIR"
mkdir -p "$ARTIFACT_DIR"

echo "=== Building linux-dhyve kernel APK ==="
echo "    Alpine:        ${ALPINE_VERSION}"
echo "    Output:        ${OUT_DIR}"
echo "    Artifacts:     ${ARTIFACT_DIR}"
echo "    Build cache:   Docker volume ${VOL_BUILD}"
echo "    Distfiles:     Docker volume ${VOL_DISTFILES}"
echo "    APK cache:     Docker volume ${VOL_APK_CACHE}"
echo ""
if docker run --rm -v "${VOL_BUILD}:/build-cache" alpine:3.21 \
        sh -c 'ls /build-cache/ 2>/dev/null | grep -q .'; then
    echo "    Warm cache detected - incremental build (~5-15 min for config changes)."
else
    echo "    Cold cache - full build (~1-2 hours). Go get a coffee."
fi
echo ""

docker run --rm \
    --platform linux/amd64 \
    -v "${PKG_DIR}:/home/builder/linux-dhyve:ro" \
    -v "${OUT_DIR}:/home/builder/packages" \
    -v "${ARTIFACT_DIR}:/home/builder/artifacts" \
    -v "${KERNEL_DIR}/build-inside.sh:/build-inside.sh:ro" \
    -v "${VOL_BUILD}:/home/builder/cache/build" \
    -v "${VOL_DISTFILES}:/var/cache/distfiles" \
    -v "${VOL_APK_CACHE}:/var/cache/apk" \
    "${BUILDER_IMAGE}" \
    sh /build-inside.sh

echo ""
echo "=== Build complete ==="
echo "    Packages:"
ls -lh "${OUT_DIR}/"*"/x86_64/"*.apk 2>/dev/null || echo "    (no .apk files found - check build output)"
echo "    Exported artifacts:"
ls -lh "${ARTIFACT_DIR}/"*"/arch/x86/boot/compressed/"* 2>/dev/null || \
    echo "    (no exported compressed boot artifacts found)"
