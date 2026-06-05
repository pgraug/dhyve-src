#!/bin/sh
set -ex

ALPINE_VERSION="3.21"

# Cache directories (mounted as Docker volumes by build_kernel.sh)
#   /home/builder/cache/build  - compiled kernel objects (survives between runs)
#   /var/cache/distfiles       - downloaded source tarballs
#   /var/cache/apk             - Alpine package downloads
CACHE_BUILD="/home/builder/cache/build"
ARTIFACTS_DIR="/home/builder/artifacts"

# Ensure Alpine repos are configured
cat > /etc/apk/repositories << EOF
https://dl-cdn.alpinelinux.org/alpine/v${ALPINE_VERSION}/main
https://dl-cdn.alpinelinux.org/alpine/v${ALPINE_VERSION}/community
EOF

apk update

# Install abuild toolchain + all kernel build dependencies upfront
# (avoids abuild -r trying to resolve deps from inside a su shell)
# The APK package cache is mounted from a Docker volume so subsequent
# runs skip the download step entirely.
apk add \
    alpine-sdk \
    perl \
    gmp-dev \
    mpc1-dev \
    mpfr-dev \
    elfutils-dev \
    bash \
    flex \
    bison \
    zstd \
    sed \
    installkernel \
    bc \
    linux-headers \
    linux-firmware-any \
    "openssl-dev>3" \
    mawk \
    diffutils \
    findutils \
    pahole \
    python3 \
    mkinitfs

# Create unprivileged build user (abuild refuses to run as root)
adduser -D -s /bin/sh builder
echo "builder ALL=(ALL) NOPASSWD: ALL" >> /etc/sudoers
addgroup builder abuild

cp -r /home/builder/linux-dhyve /home/builder/build
chown -R builder:builder /home/builder/build

# Generate a throwaway signing key for the local APK repo
# -n = don't attempt to install (avoids needing doas)
su builder -c "abuild-keygen -a -n"
# Install the public key into /etc/apk/keys/ ourselves (as root)
cp /home/builder/.abuild/*.pub /etc/apk/keys/

# Also copy the public key into the packages output directory so that
# build_live_image.sh can find it with: find /packages -name '*.pub'
cp /home/builder/.abuild/*.pub /home/builder/packages/

# Set up cache and output directory ownership
chown -R builder:builder "$CACHE_BUILD"
chown builder:builder /home/builder/packages
mkdir -p "$ARTIFACTS_DIR"
chown builder:builder "$ARTIFACTS_DIR"
chmod 777 /var/cache/distfiles

# Set parallel job count for kernel make (leave one CPU free for system
# responsiveness). On 8-core OrbStack this gives -j7, dropping cold build
# time from ~1-2h to ~15-25min.
export MAKEFLAGS="-j$(($(nproc)-1))"

# Build the package (no -r: deps already installed above)
#
# SRCDEST: where abuild stores downloaded source tarballs.
#          Mounted from the dhyve-kernel-distfiles Docker volume so the
#          kernel tarball (~130MB) is only downloaded once.
#
# BUILDDIR: where abuild unpacks sources and runs the build.
#           Mounted from the dhyve-kernel-build Docker volume.  The kernel
#           Makefile's dependency tracking means only translation units
#           affected by changed config symbols are recompiled on subsequent
#           runs, dropping build time from ~1-2h to ~5-15min.
abuild_rc=0
su builder -c "
    set -ex
    cd /home/builder/build
    export REPODEST=/home/builder/packages
    export SRCDEST=/var/cache/distfiles
    export BUILDDIR=${CACHE_BUILD}
    export ARTIFACTS_DIR=${ARTIFACTS_DIR}
    export MAKEFLAGS='${MAKEFLAGS}'
    abuild checksum
    abuild
" || abuild_rc=$?

if [ "$abuild_rc" -ne 0 ]; then
	if find /home/builder/packages -path '*/x86_64/linux-dhyve-*.apk' | \
	    grep -q .; then
		echo "WARNING: abuild exited with status $abuild_rc after creating APKs; continuing" >&2
	else
		exit "$abuild_rc"
	fi
fi
