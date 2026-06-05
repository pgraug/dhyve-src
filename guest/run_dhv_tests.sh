#!/bin/sh
# SPDX-License-Identifier: BSD-2-Clause
#
# run_dhv_tests.sh - Run dhv tests for all configured test layers and log results
#
# Run this script from the dhyve-guest directory. It changes to ../dhyve (where
# .dhv.toml lives) to execute dhv commands.
#
# Edit TEST_LAYERS, RUNS_PER_LAYER, MAX_BRANCHES, TIMEOUT and FAIL_FAST below.
#
# Usage: ./run_dhv_tests.sh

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

RUNS_PER_LAYER=20
MAX_BRANCHES="10B"
TIMEOUT=1000
FAIL_FAST=false
# ============================================================================

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
DHVE_DIR="$(cd "$SCRIPT_DIR/../dhyve" && pwd)"
SERVER_HOST=$(grep '^host' "$DHVE_DIR/.dhv.toml" | sed 's/.*= "\(.*\)"/\1/')
LOG_DIR="$SCRIPT_DIR/test-logs"
TIMESTAMP="$(date +%Y%m%d-%H%M%S)"
RESULTS_MD="$LOG_DIR/dhv-test-results-${TIMESTAMP}.md"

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
	# If the runner explicitly warns about memory hash differences
	if printf '%s\n' "$1" | grep -q 'Memory hashes differ'; then
		printf 'FAIL\n'
		return
	fi
	# Check pairwise comparison lines for hash divergences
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
	# Pass case: "All N completed runs exactly matched"
	completed=$(printf '%s\n' "$1" | sed -n 's/=== SUCCESS: All \([0-9]*\) completed runs.*/\1/p' | sed -n '1p')
	if [ -n "$completed" ]; then
		printf '%s\n' "$completed"
		return
	fi
	# Fail-fast case: "after run N diverged"
	completed=$(printf '%s\n' "$1" | sed -n 's/Fail-fast stopped collection after run \([0-9]*\) diverged.*/\1/p' | sed -n '1p')
	if [ -n "$completed" ]; then
		printf '%s\n' "$completed"
		return
	fi
	# Fallback: count "lines captured" stat lines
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

# Query HLT skip stats from all completed runs.
# The hypervisor already logs: [klog vcpu=N branch=M] HLT_SKIP from_vtsc=X target_vtsc=Y
# We SSH directly to the server to grep raw logs, avoiding dhv CLI overhead.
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

# Write markdown header
{
	printf '# dhv Test Results\n\n'
	printf 'Generated: %s\n\n' "$(date)"
	printf 'Requested runs per layer: %s\n' "$RUNS_PER_LAYER"
	printf 'Max branches: %s\n' "$MAX_BRANCHES"
	printf 'Timeout per run: %ss\n' "$TIMEOUT"
	printf 'Fail-fast: %s\n\n' "$FAIL_FAST"
	printf '| Test Layer | Log Result | State Result | Completed | Test ID | Det Lines | Branches | Duration | HLT Count | Avg Skip | Min Skip | Max Skip | Total Skip | Notes |\n'
	printf '|------------|------------|--------------|-----------|---------|-----------|----------|----------|-----------|----------|----------|----------|------------|-------|\n'
} > "$RESULTS_MD"

cd "$DHVE_DIR"

for layer in $TEST_LAYERS; do
	img_path="../dhyve-guest/${layer}.xfs.img"

	printf '\n========================================\n'
	printf '  Layer: %s\n' "$layer"
	printf '========================================\n'

	if [ ! -f "$img_path" ]; then
		printf 'WARNING: image not found: %s, skipping\n' "$img_path" >&2
		continue
	fi

	# Update .dhv.toml test_image line
	sed -i.bak "s|test_image = \".*\"|test_image = \"${img_path}\"|" .dhv.toml
	rm -f .dhv.toml.bak

	# Push artifacts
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
		printf 'WARNING: dhv push failed for %s after retries, skipping\n' "$layer" >&2
		continue
	fi

	# Build optional fail-fast flag
	if [ "$FAIL_FAST" = "true" ]; then
		ff_flag="--fail-fast-on-divergence"
	else
		ff_flag=""
	fi

	# Run tests
	printf 'dhv test --runs %s --max-branches %s --timeout %s %s\n' \
	    "$RUNS_PER_LAYER" "$MAX_BRANCHES" "$TIMEOUT" "$ff_flag"
	start_time=$(date +%s)
	# shellcheck disable=SC2086
	output=$(dhv test --runs "$RUNS_PER_LAYER" --max-branches "$MAX_BRANCHES" --timeout "$TIMEOUT" $ff_flag 2>&1)
	end_time=$(date +%s)
	elapsed=$((end_time - start_time))

	# Save full raw output
	raw_log="$LOG_DIR/dhv-test-results-${TIMESTAMP}-${layer}.log"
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

	# Gather HLT skip stats from run 1 (representative for deterministic runs)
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
printf '  All tests complete\n'
printf '  Results: %s\n' "$RESULTS_MD"
printf '========================================\n'
