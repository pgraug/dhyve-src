#!/bin/sh
# SPDX-License-Identifier: BSD-2-Clause
#
# build_kernel_with_patches.sh - Configure patches, build kernel and live image
#
# Edit PATCH_SET below to choose which patches to apply, then run this script.
# It calls set_patches.sh, build_kernel.sh and build_live_image.sh in sequence.
#
# Usage: ./build_kernel_with_patches.sh

set -e

# ============================================================================
# === CONFIGURATION - EDIT THIS LINE =========================================
# ============================================================================
PATCH_SET="all"
#
# Options:
#   "all"                    - all 25 determinism patches
#   "none"                   - no patches (stock kernel)
#   "6,7,13,17"              - comma-separated list of specific patch numbers
# ============================================================================

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR"

printf '=== Configuring patches: %s ===\n' "$PATCH_SET"
./set_patches.sh "$PATCH_SET"

printf '\n=== Building kernel ===\n'
./build_kernel.sh

printf '\n=== Building live image ===\n'
./build_live_image.sh

printf '\n=== Done. Kernel built with patches: %s ===\n' "$PATCH_SET"
