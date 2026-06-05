#!/bin/bash
set -euo pipefail

# Director determinism tests.
#
# Modes:
#   straight          Compare two independent straight-through runs.
#   restore-repeat    Restore the same midpoint snapshot twice and compare finals.
#   path-independence Compare straight-through final with snapshot/fork final.
#   all               Run all modes.
#
# Usage:
#   ./tools/test-director-determinism.sh [mode] [artifact-id]
#   ./tools/test-director-determinism.sh [artifact-id]
#
# Default mode: straight
# Default artifact: peter:director-busy-loop

DEFAULT_MODE="straight"
DEFAULT_ARTIFACT="peter:director-busy-loop"
TEST_NAME="director-determinism"
SSH_HOST="peter@ServerHost"

MODE="$DEFAULT_MODE"
ARTIFACT="$DEFAULT_ARTIFACT"

case "${1:-}" in
straight|restore-repeat|path-independence|all)
	MODE="$1"
	ARTIFACT="${2:-$DEFAULT_ARTIFACT}"
	;;
"")
	;;
*)
	ARTIFACT="$1"
	;;
esac

die()
{
	echo "ERROR: $*" >&2
	exit 1
}

wait_for_state()
{
	local session="$1"
	local target_state="$2"
	local timeout="${3:-120}"
	local i state

	state="unknown"
	for ((i = 0; i < timeout; i++)); do
		state=$(dhv director show "$session" 2>/dev/null |
		    awk '/^state:/{print $2}')
		if [[ "$state" == "$target_state" ]]; then
			return 0
		fi
		sleep 1
	done
	die "timeout waiting for session $session to reach state $target_state (last: $state)"
}

history_value()
{
	local session="$1"
	local key="$2"

	dhv director history "$session" 2>/dev/null |
	    grep 'kind=Stopped' |
	    tail -1 |
	    grep -oE "${key}=[0-9]+" |
	    cut -d= -f2
}

get_last_stop_branch_count()
{
	history_value "$1" "branch_count"
}

get_last_stop_seq()
{
	history_value "$1" "stop_seq"
}

get_last_probe_id()
{
	history_value "$1" "probe_id"
}

snapshot_path()
{
	local snap_id="$1"
	local path

	path=$(dhv director snapshot show "$snap_id" 2>/dev/null |
	    awk '/^path:/{print $2}')
	[[ -n "$path" ]] || die "cannot get path for snapshot $snap_id"
	echo "$path"
}

hash_snapshot_path()
{
	local path="$1"

	ssh "$SSH_HOST" "
		if [ ! -f '$path' ]; then
			echo 'MISSING:$path' >&2
			exit 1
		fi
		mem_hash=\$(sha256sum '$path' | awk '{print \$1}')
		kern_hash='none'
		meta_hash='none'
		if [ -f '$path.kern' ]; then
			kern_hash=\$(sha256sum '$path.kern' | awk '{print \$1}')
		fi
		if [ -f '$path.meta' ]; then
			meta_hash=\$(sha256sum '$path.meta' | awk '{print \$1}')
		fi
		echo \"mem_hash=\$mem_hash kern_hash=\$kern_hash meta_hash=\$meta_hash\"
	"
}

hash_snapshot_files()
{
	hash_snapshot_path "$(snapshot_path "$1")"
}

first_diff_offset()
{
	local path_a="$1"
	local path_b="$2"
	local suffix="${3:-}"

	ssh "$SSH_HOST" "
		if [ ! -f '$path_a$suffix' ] || [ ! -f '$path_b$suffix' ]; then
			echo 'MISSING' >&2
			exit 1
		fi
		cmp -l '$path_a$suffix' '$path_b$suffix' | head -5
	"
}

create_session()
{
	local artifact="$1"
	local extra_args="${2:-}"
	local session

	session=$(dhv director create --artifact-id "$artifact" $extra_args 2>/dev/null |
	    awk '/^session_id:/{print $2}')
	[[ -n "$session" ]] || die "failed to create session"
	echo "$session"
}

start_session()
{
	dhv director start "$1" >/dev/null
}

snapshot_session()
{
	local session="$1"
	local name="$2"
	local snap_id

	snap_id=$(dhv director snapshot create "$session" --name "$name" 2>/dev/null |
	    awk '/^snapshot_id:/{print $2}')
	[[ -n "$snap_id" ]] || die "failed to create snapshot '$name' for $session"
	echo "$snap_id"
}

fork_session()
{
	local snap_id="$1"
	local session

	session=$(dhv director fork --snapshot-id "$snap_id" 2>/dev/null |
	    awk '/^session_id:/{print $2}')
	[[ -n "$session" ]] || die "failed to fork session from snapshot $snap_id"
	echo "$session"
}

resume_session()
{
	local session="$1"
	local stop_seq="$2"

	dhv director resume "$session" --expected-stop-seq "$stop_seq" >/dev/null
}

destroy_session()
{
	local session="${1:-}"

	[[ -n "$session" ]] || return 0
	dhv director destroy "$session" >/dev/null 2>&1 || true
}

copy_snapshot_to_safe_path()
{
	local source_path="$1"
	local label="$2"
	local safe_dir="/home/peter/${TEST_NAME}-${label}-$$"

	ssh "$SSH_HOST" "
		mkdir -p '$safe_dir'
		cp '$source_path' '$safe_dir/mem'
		if [ -f '$source_path.kern' ]; then
			cp '$source_path.kern' '$safe_dir/mem.kern'
		fi
		if [ -f '$source_path.meta' ]; then
			cp '$source_path.meta' '$safe_dir/mem.meta'
		fi
	"
	echo "$safe_dir/mem"
}

parse_hash_field()
{
	local hashes="$1"
	local field="$2"

	echo "$hashes" | grep -oE "${field}=[a-f0-9]+|${field}=none" |
	    cut -d= -f2
}

get_var()
{
	local name="$1"

	printf '%s' "${!name}"
}

store_result()
{
	local prefix="$1"
	local session="$2"
	local snap_id="$3"
	local path hashes

	path=$(snapshot_path "$snap_id")
	hashes=$(hash_snapshot_path "$path")
	printf -v "${prefix}_SESSION" '%s' "$session"
	printf -v "${prefix}_SNAP" '%s' "$snap_id"
	printf -v "${prefix}_PATH" '%s' "$path"
	printf -v "${prefix}_BRANCH" '%s' "$(get_last_stop_branch_count "$session")"
	printf -v "${prefix}_PROBE" '%s' "$(get_last_probe_id "$session")"
	printf -v "${prefix}_MEM_HASH" '%s' "$(parse_hash_field "$hashes" mem_hash)"
	printf -v "${prefix}_KERN_HASH" '%s' "$(parse_hash_field "$hashes" kern_hash)"
	printf -v "${prefix}_META_HASH" '%s' "$(parse_hash_field "$hashes" meta_hash)"

	echo "  Snapshot: $snap_id"
	echo "  Path: $path"
	echo "  Final probe_id: $(get_var "${prefix}_PROBE")"
	echo "  Final branch_count: $(get_var "${prefix}_BRANCH")"
	echo "  $hashes"
}

run_to_probe1()
{
	local prefix="$1"
	local session

	session=$(create_session "$ARTIFACT" "--no-pause-on-ready")
	printf -v "${prefix}_SESSION" '%s' "$session"
	echo "Session: $session"
	start_session "$session"
	wait_for_state "$session" "Paused"
	printf -v "${prefix}_SEQ1" '%s' "$(get_last_stop_seq "$session")"
	echo "  Paused at stop_seq=$(get_var "${prefix}_SEQ1") (probe 1)"
}

resume_to_next_stop()
{
	local session="$1"
	local stop_seq="$2"
	local label="$3"

	resume_session "$session" "$stop_seq"
	wait_for_state "$session" "Paused"
	echo "  Paused at stop_seq=$(get_last_stop_seq "$session") ($label)"
}

run_straight_once()
{
	local prefix="$1"
	local label="$2"
	local session seq1 seq2 snap_id

	echo "=== STRAIGHT RUN $label ==="
	run_to_probe1 "$prefix"
	session=$(get_var "${prefix}_SESSION")
	seq1=$(get_var "${prefix}_SEQ1")
	resume_to_next_stop "$session" "$seq1" "probe 2"
	seq2=$(get_last_stop_seq "$session")
	resume_to_next_stop "$session" "$seq2" "probe 3 - final"
	snap_id=$(snapshot_session "$session" "straight-${label}-final")
	store_result "$prefix" "$session" "$snap_id"
}

run_snapshot_path_once()
{
	local prefix="$1"
	local halfway_stop="$2"
	local session seq1 seq2 mid_snap forked final_snap

	echo "=== SNAPSHOT-PATH RUN $prefix (halfway probe $halfway_stop) ==="
	run_to_probe1 "$prefix"
	session=$(get_var "${prefix}_SESSION")
	seq1=$(get_var "${prefix}_SEQ1")

	if [[ "$halfway_stop" == "1" ]]; then
		mid_snap=$(snapshot_session "$session" "midpoint-probe1")
		echo "  Midpoint snapshot: $mid_snap"
		forked=$(fork_session "$mid_snap")
		echo "  Forked session: $forked"
		destroy_session "$session"
		start_session "$forked"
		wait_for_state "$forked" "Paused"
		resume_to_next_stop "$forked" "$seq1" "probe 2"
		seq2=$(get_last_stop_seq "$forked")
		resume_to_next_stop "$forked" "$seq2" "probe 3 - final"
		final_snap=$(snapshot_session "$forked" "forked-final-probe1")
		store_result "$prefix" "$forked" "$final_snap"
		return 0
	fi

	[[ "$halfway_stop" == "2" ]] || die "unknown halfway_stop: $halfway_stop"
	resume_to_next_stop "$session" "$seq1" "probe 2"
	seq2=$(get_last_stop_seq "$session")
	mid_snap=$(snapshot_session "$session" "midpoint-probe2")
	echo "  Midpoint snapshot: $mid_snap"
	forked=$(fork_session "$mid_snap")
	echo "  Forked session: $forked"
	destroy_session "$session"
	start_session "$forked"
	wait_for_state "$forked" "Paused"
	resume_to_next_stop "$forked" "$seq2" "probe 3 - final"
	final_snap=$(snapshot_session "$forked" "forked-final-probe2")
	store_result "$prefix" "$forked" "$final_snap"
}

run_restore_from_snapshot_once()
{
	local prefix="$1"
	local snap_id="$2"
	local resume_seq="$3"
	local forked seq2 final_snap

	echo "=== RESTORE RUN $prefix ==="
	forked=$(fork_session "$snap_id")
	echo "Forked session: $forked"
	start_session "$forked"
	wait_for_state "$forked" "Paused"
	resume_to_next_stop "$forked" "$resume_seq" "probe 2"
	seq2=$(get_last_stop_seq "$forked")
	resume_to_next_stop "$forked" "$seq2" "probe 3 - final"
	final_snap=$(snapshot_session "$forked" "restore-${prefix}-final")
	store_result "$prefix" "$forked" "$final_snap"
}

compare_prefixes()
{
	local left="$1"
	local right="$2"
	local label="$3"
	local pass=1 diff
	local left_branch right_branch left_probe right_probe
	local left_mem right_mem left_kern right_kern left_meta right_meta
	local left_path right_path

	left_branch=$(get_var "${left}_BRANCH")
	right_branch=$(get_var "${right}_BRANCH")
	left_probe=$(get_var "${left}_PROBE")
	right_probe=$(get_var "${right}_PROBE")
	left_mem=$(get_var "${left}_MEM_HASH")
	right_mem=$(get_var "${right}_MEM_HASH")
	left_kern=$(get_var "${left}_KERN_HASH")
	right_kern=$(get_var "${right}_KERN_HASH")
	left_meta=$(get_var "${left}_META_HASH")
	right_meta=$(get_var "${right}_META_HASH")
	left_path=$(get_var "${left}_PATH")
	right_path=$(get_var "${right}_PATH")

	echo ""
	echo "=== COMPARISON: $label ==="
	echo "$left branch_count: $left_branch"
	echo "$right branch_count: $right_branch"
	echo "$left probe_id:     $left_probe"
	echo "$right probe_id:    $right_probe"
	echo "$left mem_hash:    $left_mem"
	echo "$right mem_hash:   $right_mem"
	echo "$left kern_hash:   $left_kern"
	echo "$right kern_hash:  $right_kern"
	echo "$left meta_hash:   $left_meta"
	echo "$right meta_hash:  $right_meta"

	if [[ "$left_branch" != "$right_branch" ]]; then
		echo "FAIL: branch_count mismatch"
		pass=0
	fi
	if [[ "$left_probe" != "$right_probe" ]]; then
		echo "FAIL: probe_id mismatch"
		pass=0
	fi
	if [[ "$left_mem" != "$right_mem" ]]; then
		echo "FAIL: mem_hash mismatch"
		diff=$(first_diff_offset "$left_path" "$right_path")
		echo "  First differing bytes (offset oct byte1 byte2):"
		while IFS= read -r line; do
			echo "    $line"
		done <<< "$diff"
		pass=0
	fi
	if [[ "$left_kern" != "$right_kern" ]]; then
		echo "FAIL: kern_hash mismatch"
		diff=$(first_diff_offset "$left_path" "$right_path" ".kern")
		echo "  First differing bytes in .kern (offset oct byte1 byte2):"
		while IFS= read -r line; do
			echo "    $line"
		done <<< "$diff"
		pass=0
	fi
	if [[ "$left_meta" != "$right_meta" ]]; then
		echo "NOTE: meta_hash mismatch; .meta is diagnostic only"
	fi

	if [[ "$pass" == "1" ]]; then
		echo "PASS: branch count, probe, memory, and .kern match"
	fi
	return $((1 - pass))
}

run_straight_mode()
{
	local pass=0

	run_straight_once "RUN_A" "A"
	destroy_session "$RUN_A_SESSION"
	RUN_A_PATH=$(copy_snapshot_to_safe_path "$RUN_A_PATH" "straight-a")
	run_straight_once "RUN_B" "B"
	if ! compare_prefixes "RUN_A" "RUN_B" "straight-through two-run"; then
		pass=1
	fi
	destroy_session "$RUN_B_SESSION"
	return "$pass"
}

run_restore_repeat_mode()
{
	local seed_session seed_seq seed_snap pass=0

	echo "=== RESTORE SEED ==="
	run_to_probe1 "SEED"
	seed_session="$SEED_SESSION"
	seed_seq="$SEED_SEQ1"
	seed_snap=$(snapshot_session "$seed_session" "restore-repeat-seed")
	echo "  Seed snapshot: $seed_snap"
	destroy_session "$seed_session"
	run_restore_from_snapshot_once "RESTORE_A" "$seed_snap" "$seed_seq"
	destroy_session "$RESTORE_A_SESSION"
	RESTORE_A_PATH=$(copy_snapshot_to_safe_path "$RESTORE_A_PATH" "restore-a")
	run_restore_from_snapshot_once "RESTORE_B" "$seed_snap" "$seed_seq"
	if ! compare_prefixes "RESTORE_A" "RESTORE_B" "restore same snapshot twice"; then
		pass=1
	fi
	destroy_session "$RESTORE_B_SESSION"
	return "$pass"
}

run_path_independence_mode()
{
	local halfway_stop="$1"
	local pass=0

	run_straight_once "BASELINE" "baseline-p$halfway_stop"
	destroy_session "$BASELINE_SESSION"
	BASELINE_PATH=$(copy_snapshot_to_safe_path "$BASELINE_PATH" "baseline-p$halfway_stop")
	run_snapshot_path_once "SNAPSHOT" "$halfway_stop"
	if ! compare_prefixes "BASELINE" "SNAPSHOT" "path independence probe $halfway_stop"; then
		pass=1
	fi
	destroy_session "$SNAPSHOT_SESSION"
	return "$pass"
}

verify_access()
{
	if ! ssh -o ConnectTimeout=5 "$SSH_HOST" true >/dev/null 2>&1; then
		die "cannot ssh to $SSH_HOST"
	fi
}

main()
{
	local straight_pass=0 restore_pass=0 path1_pass=0 path2_pass=0

	echo "Mode: $MODE"
	echo "Artifact: $ARTIFACT"
	verify_access

	case "$MODE" in
	straight)
		run_straight_mode
		;;
	restore-repeat)
		run_restore_repeat_mode
		;;
	path-independence)
		run_path_independence_mode 1 || path1_pass=1
		run_path_independence_mode 2 || path2_pass=1
		if [[ "$path1_pass" != "0" || "$path2_pass" != "0" ]]; then
			return 1
		fi
		;;
	all)
		run_straight_mode || straight_pass=1
		run_restore_repeat_mode || restore_pass=1
		run_path_independence_mode 1 || path1_pass=1
		run_path_independence_mode 2 || path2_pass=1
		echo ""
		echo "=== SUMMARY ==="
		[[ "$straight_pass" == "0" ]] && echo "straight: PASS" || echo "straight: FAIL"
		[[ "$restore_pass" == "0" ]] && echo "restore-repeat: PASS" || echo "restore-repeat: FAIL"
		[[ "$path1_pass" == "0" ]] && echo "path probe 1: PASS" || echo "path probe 1: FAIL"
		[[ "$path2_pass" == "0" ]] && echo "path probe 2: PASS" || echo "path probe 2: FAIL"
		if [[ "$straight_pass" != "0" || "$restore_pass" != "0" ||
		    "$path1_pass" != "0" || "$path2_pass" != "0" ]]; then
			return 1
		fi
		;;
	*)
		die "unknown mode: $MODE"
		;;
	esac
}

main "$@"
