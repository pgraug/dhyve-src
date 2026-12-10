#!/bin/sh
#
# build_live_image_inside.sh - Run inside Docker by build_live_image.sh
#
# Builds vmlinuz-dhyve, initramfs-dhyve, and alpine-base.xfs.img.
# Environment (set by build_live_image.sh via -e flags):
#   ALPINE_VERSION  - e.g. "3.21"
#
# Bind mounts (set by build_live_image.sh):
#   /src        - dhyve-guest repo root (read-only)
#   /packages   - kernel/packages output dir (read-only)
#   /out        - output directory (read-write)
#

set -ex

ALPINE_VERSION="${ALPINE_VERSION:-3.21}"

# -----------------------------------------------------------------------
# Step 1: Install build tools
# -----------------------------------------------------------------------
apk add --no-cache \
    alpine-sdk \
    mkinitfs \
    xfsprogs \
    musl-utils

# -----------------------------------------------------------------------
# Step 2: Trust the local APK signing key and set up local repo
# -----------------------------------------------------------------------
mkdir -p /etc/apk/keys
# The .pub key was copied into /packages by build-inside.sh
find /packages -name '*.pub' -exec cp {} /etc/apk/keys/ \;

# Add local packages as a repo (highest priority).
# abuild nests packages under <user>/x86_64; find the dir with APKINDEX.
LOCAL_REPO=$(find /packages -name "APKINDEX.tar.gz" -exec dirname {} \; | head -1)
echo "$LOCAL_REPO" >> /etc/apk/repositories
# Also add the standard Alpine repos for dependencies
echo "https://dl-cdn.alpinelinux.org/alpine/v${ALPINE_VERSION}/main" >> /etc/apk/repositories
echo "https://dl-cdn.alpinelinux.org/alpine/v${ALPINE_VERSION}/community" >> /etc/apk/repositories

# -----------------------------------------------------------------------
# Step 3: Build the Alpine rootfs staging area
# -----------------------------------------------------------------------
STAGING=/staging
mkdir -p "$STAGING"

# Copy APKs to a writable local directory (apk --repository with local
# paths is unreliable in Alpine 3.21; installing by direct path works).
LOCAL_APKS=/tmp/local-apks
cp -r "$LOCAL_REPO" "$LOCAL_APKS"

# The staging root needs its own APK keys configured
mkdir -p "$STAGING/etc/apk/keys"
cp /etc/apk/keys/*.pub "$STAGING/etc/apk/keys/"

# Install into staging root. Install linux-dhyve (and its transitive deps
# from Alpine repos) by passing the .apk file directly, then install the
# rest of the base system from the standard repos.
apk add --no-cache \
    --root "$STAGING" \
    --initdb \
    --arch x86_64 \
    --repository "https://dl-cdn.alpinelinux.org/alpine/v${ALPINE_VERSION}/main" \
    --repository "https://dl-cdn.alpinelinux.org/alpine/v${ALPINE_VERSION}/community" \
    --allow-untrusted \
    alpine-base \
    busybox \
    iproute2 \
    "$LOCAL_APKS/linux-dhyve-"*.apk

# -----------------------------------------------------------------------
# Step 4: Build and install guest helper binaries
# -----------------------------------------------------------------------
gcc -static -O2 -o /tmp/vmcall_exit /src/vmcall_exit.c
gcc -static -O2 -o /tmp/vmcall_probe /src/vmcall_probe.c
gcc -static -O2 -o /tmp/debug-agent /src/debug-agent.c
strip /tmp/vmcall_exit
strip /tmp/vmcall_probe
strip /tmp/debug-agent
mkdir -p "$STAGING/usr/local/bin"
cp /tmp/vmcall_exit "$STAGING/usr/local/bin/vmcall_exit"
cp /tmp/vmcall_probe "$STAGING/usr/local/bin/vmcall_probe"
cp /tmp/debug-agent "$STAGING/usr/local/bin/debug-agent"
chmod 755 "$STAGING/usr/local/bin/vmcall_exit"
chmod 755 "$STAGING/usr/local/bin/vmcall_probe"
chmod 755 "$STAGING/usr/local/bin/debug-agent"

# -----------------------------------------------------------------------
# Step 5: Patch /etc/inittab to run /test/init.sh via busybox init
# -----------------------------------------------------------------------
mkdir -p "$STAGING/test"
cat > "$STAGING/etc/inittab" << 'INITTAB'
# /etc/inittab - patched by build_live_image.sh for dhyve
# Bare busybox init: no OpenRC, fast deterministic boot.
::sysinit:/bin/hostname -F /etc/hostname
console::once:/test/init.sh
::shutdown:/sbin/halt
INITTAB

# -----------------------------------------------------------------------
# Step 6: Locate the kernel version string
# -----------------------------------------------------------------------
KVER=$(ls "$STAGING/lib/modules/" | head -1)
if [ -z "$KVER" ]; then
    echo "ERROR: Could not find kernel modules in $STAGING/lib/modules/"
    exit 1
fi
echo "Kernel version: $KVER"

# -----------------------------------------------------------------------
# Step 7: Copy kernel image out
# -----------------------------------------------------------------------
VMLINUZ="$STAGING/boot/vmlinuz-dhyve"
if [ ! -f "$VMLINUZ" ]; then
    VMLINUZ=$(ls "$STAGING/boot/vmlinuz-"* 2>/dev/null | head -1)
fi
if [ ! -f "$VMLINUZ" ]; then
    echo "ERROR: vmlinuz not found in $STAGING/boot/"
    ls "$STAGING/boot/" || true
    exit 1
fi
cp "$VMLINUZ" /out/vmlinuz-dhyve
chmod 644 /out/vmlinuz-dhyve
echo "Copied kernel: $(ls -lh /out/vmlinuz-dhyve)"

# -----------------------------------------------------------------------
# Step 7b: Copy System.map out (for dhyve_rip_translate.sh symbol lookup)
# -----------------------------------------------------------------------
SYSMAP=$(ls "$STAGING/boot/System.map-"* 2>/dev/null | head -1)
if [ -n "$SYSMAP" ] && [ -f "$SYSMAP" ]; then
    cp "$SYSMAP" /out/System.map-dhyve
    chmod 644 /out/System.map-dhyve
    echo "Copied System.map: $(ls -lh /out/System.map-dhyve)"
else
    echo "WARNING: System.map not found in $STAGING/boot/ (CONFIG_KALLSYMS not set?)"
    ls "$STAGING/boot/" || true
fi

# -----------------------------------------------------------------------
# Step 8: Build initramfs with our custom /init
# -----------------------------------------------------------------------
mkinitfs \
    -b "$STAGING" \
    -F "base xfs overlay" \
    -i /src/initramfs-init \
    -o /out/initramfs-dhyve \
    "$KVER"
echo "Built initramfs: $(ls -lh /out/initramfs-dhyve)"

# -----------------------------------------------------------------------
# Step 8b: Add busybox applet symlinks to initramfs
#
# mkinitfs includes busybox but does not run 'busybox --install', so
# applets like mount, sleep, mkdir, switch_root etc. are missing.
# Unpack the initramfs, create symlinks for every busybox applet,
# then repack.
# -----------------------------------------------------------------------
INITRAMFS_DIR=/tmp/initramfs-tree
rm -rf "$INITRAMFS_DIR"
mkdir -p "$INITRAMFS_DIR"

# Unpack (gzip-compressed cpio)
gunzip -c /out/initramfs-dhyve | ( cd "$INITRAMFS_DIR" && cpio -i -d -m 2>/dev/null )

# Create symlinks for all busybox applets.
# Use the busybox binary from inside the initramfs tree (same arch as
# the container). busybox --list gives one applet per line.
INITRAMFS_BUSYBOX="$INITRAMFS_DIR/bin/busybox"
"$INITRAMFS_BUSYBOX" --list | while read applet; do
    target="$INITRAMFS_DIR/bin/$applet"
    if [ ! -e "$target" ]; then
        ln -s busybox "$target"
    fi
done
echo "Busybox applets installed in initramfs bin/"

# Repack
( cd "$INITRAMFS_DIR" && find . | cpio -o -H newc 2>/dev/null ) | gzip -9 > /out/initramfs-dhyve
chmod 644 /out/initramfs-dhyve
echo "Repacked initramfs with busybox symlinks: $(ls -lh /out/initramfs-dhyve)"

# -----------------------------------------------------------------------
# Step 9: Pack the rootfs into an XFS image
# -----------------------------------------------------------------------
rm -rf "$STAGING/boot"

du_kb=$(du -sk "$STAGING" | cut -f1)
image_kb=$((du_kb + 262144))
if [ "$image_kb" -lt 327680 ]; then
    image_kb=327680
fi
# Round up to the next 4 KiB boundary so the image is page-aligned for bhyve.
image_kb=$(((image_kb + 3) / 4 * 4))
dd if=/dev/zero of=/tmp/alpine-base.xfs.img bs=1024 count="$image_kb"
mkfs.xfs -q -f -m reflink=0,rmapbt=0,inobtcount=0,bigtime=0 -i nrext64=0 -L alpine-base /tmp/alpine-base.xfs.img
mkdir -p /mnt/alpine-base

# Ensure loop device nodes exist inside the container
if [ ! -e /dev/loop-control ]; then
	mknod /dev/loop-control c 10 237 || true
fi
if [ ! -e /dev/loop0 ]; then
	mknod /dev/loop0 b 7 0 || true
fi

LOOPDEV=$(losetup -f)
losetup -f /tmp/alpine-base.xfs.img
mount -t xfs "$LOOPDEV" /mnt/alpine-base
cp -a "$STAGING"/. /mnt/alpine-base/
sync
umount /mnt/alpine-base
losetup -d "$LOOPDEV"
cp /tmp/alpine-base.xfs.img /out/alpine-base.xfs.img
chmod 644 /out/alpine-base.xfs.img
echo "Built XFS image: $(ls -lh /out/alpine-base.xfs.img)"
