#!/bin/sh
# SPDX-License-Identifier: BSD-2-Clause
#
# build_test_layers.sh - Build XFS images for all configured test layers
#
# Edit the TEST_LAYERS list below to add or remove layers.
# Each name must match a directory under test-layers/ containing init.sh.
#
# Usage: ./build_test_layers.sh

set -u

# ============================================================================
# === CONFIGURATION - EDIT THIS LIST =========================================
# ============================================================================
TEST_LAYERS="
hello-world
chaos-probe
race-file
randomness
busy-spin-starvation
timer-fence-mtrap
nerdctl-compose-smoke
nerdctl-compose-network
valthree
tsc-zero-delta
dining-philosophers
etcd-leader-isolation
netem-smoke
process-net
"
# ============================================================================

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR"

for layer in $TEST_LAYERS; do
	src_dir="test-layers/${layer}"
	out_img="${layer}.xfs.img"

	if [ ! -d "$src_dir" ]; then
		printf 'WARNING: source directory "%s" not found, skipping\n' "$src_dir" >&2
		continue
	fi

	printf '\n=== Building test layer: %s ===\n' "$layer"
	if ! ./build_test_layer.sh "$src_dir" "$out_img"; then
		printf 'WARNING: build failed for %s\n' "$layer" >&2
		continue
	fi
done

printf '\n=== All configured test layers built ===\n'
