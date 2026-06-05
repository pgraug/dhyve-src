#!/bin/sh
# build_three_kernels.sh - Build linux-dhyve with three patch configs and save outputs
set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR"

mkdir -p kernel-builds

build_and_save() {
	name="$1"
	patch_spec="$2"

	echo ""
	echo "========================================"
	echo "  Building: $name"
	echo "  Patches: $patch_spec"
	echo "========================================"

	./set_patches.sh "$patch_spec"
	./build_kernel.sh --clean
	./build_live_image.sh

	out_dir="kernel-builds/$name"
	mkdir -p "$out_dir"

	# Copy everything needed to switch to this kernel later
	cp -r kernel/packages "$out_dir/"
	cp -r kernel/artifacts "$out_dir/"
	cp vmlinuz-dhyve "$out_dir/"
	cp System.map-dhyve "$out_dir/"
	cp initramfs-dhyve "$out_dir/"
	cp alpine-base.xfs.img "$out_dir/"

	echo "  Saved to: $out_dir"
}

# 1. All patches except 26 (the normal deterministic set)
#build_and_save "none" "none"

#build_and_save "peter-minimal" "6,7,9,10,11,12,13,14,15,16,17,22,23"

#build_and_save "iterated-minimal" "6,7,13,14,15,16,17,22,23"

#build_and_save "all-except-26" "1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25"

build_and_save "none" "none"

# 2. Only patch 26 (spurious fault trace)
#build_and_save "only-26" "26"

# 3. No patches (stock kernel)
#build_and_save "none" "none"

# Restore the "all-except-26" set to the repo root as the default
# so normal development/testing continues with the deterministic kernel.
#echo ""
echo "========================================"
echo "  Restoring default: all-except-26"
echo "========================================"
#cp kernel-builds/all-except-26/vmlinuz-dhyve .
#cp kernel-builds/all-except-26/System.map-dhyve .
#cp kernel-builds/all-except-26/initramfs-dhyve .
#cp kernel-builds/all-except-26/alpine-base.xfs.img .
./set_patches.sh 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25

echo ""
echo "=== All builds complete ==="
echo "To switch .dhv.toml to a different kernel, change these paths:"
echo "  vmlinuz     = ../dhyve-guest/kernel-builds/<name>/vmlinuz-dhyve"
echo "  system_map  = ../dhyve-guest/kernel-builds/<name>/System.map-dhyve"
echo "  initramfs   = ../dhyve-guest/kernel-builds/<name>/initramfs-dhyve"
echo "  base_image  = ../dhyve-guest/kernel-builds/<name>/alpine-base.xfs.img"
