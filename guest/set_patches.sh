#!/bin/sh
# set_patches.sh - Configure which patches are enabled in APKBUILD
#
# Usage: ./set_patches.sh <patch-list>
#   patch-list: comma-separated list of patch numbers (1-26)
#   or "all" for all patches, or "none" for no patches

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
APKBUILD="$SCRIPT_DIR/kernel/linux-dhyve/APKBUILD"
BACKUP="$SCRIPT_DIR/kernel/linux-dhyve/APKBUILD.backup"

# Create backup if not exists
if [ ! -f "$BACKUP" ]; then
    cp "$APKBUILD" "$BACKUP"
fi

PATCH_FILES="
0001-powerpc-boot-wrapper-Add-z-notext-flag-for-ppc64le.patch
0002-x86-Compress-vmlinux-with-zstd-19-instead-of-22.patch
0003-kexec-add-kexec_load_disabled-boot-option.patch
0004-objtool-respect-AWK-setting.patch
0005-powerpc-config-defang-gcc-check-for-stack-protector-.patch
0006-dhyve-determinism.patch
0007-dhyve-no-timer-check.patch
0008-dhyve-rng-determinism.patch
0009-dhyve-sched-clock-no-retry.patch
0010-dhyve-timekeeping-no-retry.patch
0011-dhyve-cyc2ns-no-retry.patch
0012-dhyve-sched-clock-local-no-retry.patch
0013-dhyve-seqcount-no-retry.patch
0014-dhyve-tlb-no-pcid-lazy-flush.patch
0015-dhyve-no-mmu-gather-merge-vmas.patch
0016-dhyve-rng-no-rdseed-rdrand.patch
0017-dhyve-fixed-fib-multipath-seed.patch
0018-dhyve-no-msr-tracepoints.patch
0019-dhyve-static-call-breadcrumbs.patch
0020-dhyve-decompressor-breadcrumbs.patch
0021-dhyve-tsc-refine-breadcrumbs.patch
0022-dhyve-random-no-device-rdtsc.patch
0023-dhyve-rng-no-timing-entropy.patch
0024-dhyve-vmgenid-no-rng.patch
0025-dhyve-vmgenid-no-devm-kmalloc.patch
0026-dhyve-spurious-fault-trace.patch
"

if [ "$1" = "all" ]; then
    ENABLED="1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26"
elif [ "$1" = "none" ]; then
    ENABLED=""
else
    ENABLED="$1"
fi

ENABLED_SET=""
for num in $(echo "$ENABLED" | tr ',' ' '); do
    ENABLED_SET="$ENABLED_SET $num "
done

# Extract version from backup to generate matching sha512sums
pkgver=$(grep '^pkgver=' "$BACKUP" | sed 's/pkgver=//')
_kernver=${pkgver%.*}

generate_source() {
    echo 'source="https://cdn.kernel.org/pub/linux/kernel/v${pkgver%%.*}.x/linux-$_kernver.tar.xz'
    i=1
    for patch in $PATCH_FILES; do
        if echo "$ENABLED_SET" | grep -q " $i "; then
            printf '\t%s\n' "$patch"
        fi
        i=$((i + 1))
    done
    printf '\tvirt.x86_64.config\n'
    printf '\tdhyve.config\n'
    printf '\t"\n'
}

generate_sha512sums() {
    printf 'sha512sums="\n'
    printf '  SKIP  patch-%s.patch.xz\n' "$pkgver"
    printf '  SKIP  linux-%s.tar.xz\n' "$_kernver"
    i=1
    for patch in $PATCH_FILES; do
        if echo "$ENABLED_SET" | grep -q " $i "; then
            printf '  SKIP  %s\n' "$patch"
        fi
        i=$((i + 1))
    done
    printf '  SKIP  virt.x86_64.config\n'
    printf '\tSKIP  dhyve.config\n'
    printf '\t"\n'
}

awk -v src="$(generate_source)" -v sums="$(generate_sha512sums)" '
/^source="/ {
    print src
    while (getline > 0) {
        if (/^\t"$/) break
    }
    next
}
/^sha512sums="/ {
    print sums
    while (getline > 0) {
        if (/^\t"$/) break
    }
    next
}
{ print }
' "$BACKUP" > "$APKBUILD.tmp"

mv "$APKBUILD.tmp" "$APKBUILD"

echo "APKBUILD configured with patches: ${ENABLED:-none}"
