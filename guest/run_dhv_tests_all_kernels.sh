#!/bin/sh
# SPDX-License-Identifier: BSD-2-Clause
#
# run_dhv_tests_all_kernels.sh - Run dhv tests for all configured test layers
# against all three kernel builds, saving results per kernel.
#
# Run this script from the dhyve-guest directory.
#
# Edit TEST_LAYERS, RUNS_PER_LAYER, MAX_BRANCHES, TIMEOUT, FAIL_FAST, and
# KERNEL_BUILDS at the top.
#
# Usage: ./run_dhv_tests_all_kernels.sh

set -u

# ============================================================================
# === CONFIGURATION - EDIT THESE LINES =======================================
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

RUNS_PER_LAYER=60
MAX_BRANCHES="100B"
TIMEOUT=1000
FAIL_FAST=true

# Format: "name:directory_relative_to_dhyve-guest"
KERNEL_BUILDS="
all-except-26:kernel-builds/all-except-26
none:kernel-builds/none
peter-minimal:kernel-builds/peter-minimal
peter-copy:kernel-builds/peter-copy
"
#only-26:kernel-builds/only-26
# ============================================================================

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
DHVE_DIR="$(cd "$SCRIPT_DIR/../dhyve" && pwd)"
SERVER_HOST=$(grep '^host' "$DHVE_DIR/.dhv.toml" | sed 's/.*= "\(.*\)"/\1/')
LOG_DIR="$SCRIPT_DIR/test-logs"
GLOBAL_TIMESTAMP="$(date +%Y%m%d-%H%M%S)"

mkdir -p "$LOG_DIR"

extract_test_id() {
	printf '%s\n' "$1" |
	    sed -n 's/^Done (test_id: \([^,]*\), exit_code: .*$/\1/p' |
	    sed -n '1p'
}

extract_log_result() {
	if printf '%s\n' "$1" | grep -q '=== SUCCESS:'; then
		printf 'PASS\n'
	elif printf '%s\n' "$1" | grep -q '=== FAILURE:'; then
		printf 'FAIL\n'
	else
		printf 'N/A\n'
	fi
}

extract_state_result() {
	if printf '%s\n' "$1" | grep -q 'Memory hashes differ'; then
		printf 'FAIL\n'
		return
	fi
	pairwise=$(printf '%s\n' "$1" | grep 'run .* vs run .*:' || true)
	if [ -z "$pairwise" ]; then
		printf 'N/A\n'
		return
	fi
	if printf '%s\n' "$pairwise" | grep -qE 'mem differ|regs differ'; then
		printf 'FAIL\n'
	else
		printf 'PASS\n'
	fi
}

extract_completed_runs() {
	completed=$(printf '%s\n' "$1" | sed -n 's/=== SUCCESS: All \([0-9]*\) completed runs.*/\1/p' | sed -n '1p')
	if [ -n "$completed" ]; then
		printf '%s\n' "$completed"
		return
	fi
	completed=$(printf '%s\n' "$1" | sed -n 's/Fail-fast stopped collection after run \([0-9]*\) diverged.*/\1/p' | sed -n '1p')
	if [ -n "$completed" ]; then
		printf '%s\n' "$completed"
		return
	fi
	printf '%s\n' "$1" | grep -c 'lines captured ('
}

extract_det_lines() {
	line=$(printf '%s\n' "$1" | grep '=== SUCCESS:')
	if [ -n "$line" ]; then
		printf '%s\n' "$line" |
		    sed -n 's/.*(\([0-9]*\) normalized lines.*/\1/p' |
		    sed -n '1p'
	else
		printf '%s\n' "$1" |
		    sed -n 's/.*(\([0-9]*\) det lines.*/\1/p' |
		    sed -n '1p'
	fi
}

extract_branches() {
	line=$(printf '%s\n' "$1" | grep '=== SUCCESS:')
	if [ -n "$line" ]; then
		printf '%s\n' "$line" |
		    sed -n 's/.*max branch \([0-9]*\)).*/\1/p' |
		    sed -n '1p'
	else
		printf '%s\n' "$1" |
		    sed -n 's/.* \([0-9]*\) branches.*/\1/p' |
		    sed -n '1p'
	fi
}

get_notes() {
	if printf '%s\n' "$1" | grep -q '=== SUCCESS:'; then
		printf 'clean exit\n'
	elif printf '%s\n' "$1" | grep -q 'outcome: Cancelled'; then
		printf 'cancelled\n'
	elif printf '%s\n' "$1" | grep -q 'outcome: Fail'; then
		printf 'divergence detected\n'
	else
		printf 'see raw log\n'
	fi
}

gather_hlt_stats() {
	test_id="$1"
	hlt_output=$(ssh root@"$SERVER_HOST" "grep 'HLT_SKIP' /tmp/dhvd/${test_id}/run_1.log 2>/dev/null" 2>/dev/null)
	if [ -z "$hlt_output" ]; then
		printf '0 N/A N/A N/A 0\n'
		return
	fi

	stats=$(printf '%s\n' "$hlt_output" | awk '
		/HLT_SKIP from_vtsc=/ {
			for (i = 1; i <= NF; i++) {
				if ($i ~ /^from_vtsc=/) {
					split($i, a, "=");
					from = a[2];
				}
				if ($i ~ /^target_vtsc=/) {
					split($i, a, "=");
					to = a[2];
				}
			}
			if (from != "" && to != "") {
				skip = to - from;
				count++;
				total += skip;
				if (count == 1 || skip < min) min = skip;
				if (skip > max) max = skip;
			}
		}
		END {
			if (count > 0) {
				printf "%d %.0f %d %d %d", count, total/count, min, max, total;
			} else {
				printf "0 N/A N/A N/A 0";
			}
		}
	')
	printf '%s\n' "$stats"
}

# Update .dhv.toml artifact paths to point to a specific kernel build
update_dhv_toml_artifacts() {
	kernel_artifacts_dir="$1"

	# Update kernel artifact paths (leave test_image and remote_dir alone)
	sed -i.bak "s|vmlinuz = \".*\"|vmlinuz = \"${kernel_artifacts_dir}/vmlinuz-dhyve\"|" .dhv.toml
	sed -i.bak "s|system_map = \".*\"|system_map = \"${kernel_artifacts_dir}/System.map-dhyve\"|" .dhv.toml
	sed -i.bak "s|initramfs = \".*\"|initramfs = \"${kernel_artifacts_dir}/initramfs-dhyve\"|" .dhv.toml
	sed -i.bak "s|base_image = \".*\"|base_image = \"${kernel_artifacts_dir}/alpine-base.xfs.img\"|" .dhv.toml
	rm -f .dhv.toml.bak
}

# Reset .dhv.toml test_image line
update_dhv_toml_test_image() {
	img_path="$1"
	sed -i.bak "s|test_image = \".*\"|test_image = \"${img_path}\"|" .dhv.toml
	rm -f .dhv.toml.bak
}

# ---------------------------------------------------------------------------
# Main loop: one kernel build at a time
# ---------------------------------------------------------------------------

cd "$DHVE_DIR"

for build in $KERNEL_BUILDS; do
	kernel_name=$(printf '%s\n' "$build" | cut -d: -f1)
	kernel_dir=$(printf '%s\n' "$build" | cut -d: -f2)
	kernel_artifacts_dir="../dhyve-guest/${kernel_dir}"

	printf '\n########################################\n'
	printf '  Kernel build: %s\n' "$kernel_name"
	printf '  Artifacts: %s\n' "$kernel_artifacts_dir"
	printf '########################################\n'

	# Verify kernel artifacts exist
	for f in vmlinuz-dhyve initramfs-dhyve alpine-base.xfs.img; do
		if [ ! -f "${kernel_artifacts_dir}/${f}" ]; then
			printf 'WARNING: missing %s/%s, skipping this kernel build\n' \
			    "$kernel_artifacts_dir" "$f" >&2
			continue 2
		fi
	done

	# Point .dhv.toml at this kernel's artifacts
	update_dhv_toml_artifacts "$kernel_artifacts_dir"

	# Fresh timestamp for this kernel loop so raw logs don't collide
	KERNEL_TIMESTAMP="${GLOBAL_TIMESTAMP}-${kernel_name}"
	RESULTS_MD="$LOG_DIR/dhv-test-results-${KERNEL_TIMESTAMP}.md"

	# Write markdown header
	{
		printf '# dhv Test Results\n\n'
		printf 'Generated: %s\n\n' "$(date)"
		printf 'Kernel build: %s\n' "$kernel_name"
		printf 'Kernel artifacts: %s\n\n' "$kernel_artifacts_dir"
		printf 'Requested runs per layer: %s\n' "$RUNS_PER_LAYER"
		printf 'Max branches: %s\n' "$MAX_BRANCHES"
		printf 'Timeout per run: %ss\n' "$TIMEOUT"
		printf 'Fail-fast: %s\n\n' "$FAIL_FAST"
		printf '| Test Layer | Log Result | State Result | Completed | Test ID | Det Lines | Branches | Duration | HLT Count | Avg Skip | Min Skip | Max Skip | Total Skip | Notes |\n'
		printf '|------------|------------|--------------|-----------|---------|-----------|----------|----------|-----------|----------|----------|----------|------------|-------|\n'
	} > "$RESULTS_MD"

	# Build fail-fast flag
	if [ "$FAIL_FAST" = "true" ]; then
		ff_flag="--fail-fast-on-divergence"
	else
		ff_flag=""
	fi

	# -----------------------------------------------------------------------
	# Test layer loop
	# -----------------------------------------------------------------------
	for layer in $TEST_LAYERS; do
		img_path="../dhyve-guest/${layer}.xfs.img"

		printf '\n========================================\n'
		printf '  Layer: %s  |  Kernel: %s\n' "$layer" "$kernel_name"
		printf '========================================\n'

		if [ ! -f "$img_path" ]; then
			printf 'WARNING: image not found: %s, skipping\n' "$img_path" >&2
			continue
		fi

		# Update .dhv.toml test_image line
		update_dhv_toml_test_image "$img_path"

		# Push artifacts (includes kernel + test image)
		printf 'dhv push\n'
		push_ok=false
		for _ in 1 2 3 4 5; do
			if dhv push 2>&1; then
				push_ok=true
				break
			fi
			printf '  push blocked, retrying in 10s...\n'
			sleep 10
		done
		if [ "$push_ok" != "true" ]; then
			printf 'WARNING: dhv push failed for %s / %s after retries, skipping\n' \
			    "$kernel_name" "$layer" >&2
			continue
		fi

		# Run tests
		printf 'dhv test --runs %s --max-branches %s --timeout %s %s\n' \
		    "$RUNS_PER_LAYER" "$MAX_BRANCHES" "$TIMEOUT" "$ff_flag"
		start_time=$(date +%s)
		# shellcheck disable=SC2086
		output=$(dhv test --runs "$RUNS_PER_LAYER" --max-branches "$MAX_BRANCHES" --timeout "$TIMEOUT" $ff_flag 2>&1)
		end_time=$(date +%s)
		elapsed=$((end_time - start_time))

		# Save full raw output (per-kernel timestamp prevents collisions)
		raw_log="$LOG_DIR/dhv-test-results-${KERNEL_TIMESTAMP}-${layer}.log"
		printf '%s\n' "$output" > "$raw_log"

		# Parse key fields
		test_id=$(extract_test_id "$output")
		test_id=${test_id:-unknown}

		log_result=$(extract_log_result "$output")
		state_result=$(extract_state_result "$output")
		completed=$(extract_completed_runs "$output")
		completed=${completed:-N/A}

		det_lines=$(extract_det_lines "$output")
		branches=$(extract_branches "$output")
		det_lines=${det_lines:-N/A}
		branches=${branches:-N/A}

		notes=$(get_notes "$output")

		# Gather HLT skip stats from run 1
		if [ "$test_id" != "unknown" ] && [ "$test_id" != "" ]; then
			set -- $(gather_hlt_stats "$test_id")
			hlt_count="$1"
			hlt_avg="$2"
			hlt_min="$3"
			hlt_max="$4"
			hlt_total="$5"
		else
			hlt_count="N/A"
			hlt_avg="N/A"
			hlt_min="N/A"
			hlt_max="N/A"
			hlt_total="N/A"
		fi

		# Append to markdown table
		printf '| %s | %s | %s | %s | %s | %s | %s | %ss | %s | %s | %s | %s | %s | %s |\n' \
		    "$layer" "$log_result" "$state_result" "$completed" "$test_id" \
		    "$det_lines" "$branches" "$elapsed" \
		    "$hlt_count" "$hlt_avg" "$hlt_min" "$hlt_max" "$hlt_total" "$notes" \
		    >> "$RESULTS_MD"

		printf '  -> log=%s state=%s completed=%s/%s (test_id: %s, %ss)\n' \
		    "$log_result" "$state_result" "$completed" "$RUNS_PER_LAYER" "$test_id" "$elapsed"
	done

	printf '\n========================================\n'
	printf '  Kernel build complete: %s\n' "$kernel_name"
	printf '  Results: %s\n' "$RESULTS_MD"
	printf '========================================\n'

	# Clean up remote /tmp/dhvd between kernel builds to avoid disk-full aborts.
	# All needed data has already been saved locally above.
	printf '  Cleaning remote /tmp/dhvd...\n'
	ssh root@ServerHost 'find /tmp/dhvd -mindepth 1 -delete' || true
done

printf '\n########################################\n'
printf '  ALL KERNEL BUILDS TESTED\n'
printf '  Results in: %s\n' "$LOG_DIR"
printf '########################################\n'
