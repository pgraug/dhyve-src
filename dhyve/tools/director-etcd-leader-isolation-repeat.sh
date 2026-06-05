#!/bin/bash
set -euo pipefail

DEFAULT_RUNS=2
TEST_NAME="director-etcd-leader-isolation"
SSH_HOST="peter@ServerHost"
SERVER_WORKSPACES_BASE="/home/dhv/workspaces"
STATE_POLL_SECONDS=2
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
REPO_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
CLAIMED_CREATED_SESSION_IDS=$'\n'
SNAPSHOT_NAME_PREFIX="repeat"
ACTIVE_SESSION=""
ACTIVE_VM_ID=""

SNAPSHOT_ID="${1:-}"
RUNS="${2:-$DEFAULT_RUNS}"

die()
{
	echo "ERROR: $*" >&2
	exit 1
}

usage()
{
	echo "Usage: ./tools/director-etcd-leader-isolation-repeat.sh <snapshot-id> [runs]" >&2
	exit 1
}

retry_output()
{
	local attempts="$1"
	shift
	local i output

	for ((i = 1; i <= attempts; i++)); do
		if output=$("$@" 2>/dev/null); then
			if [[ -n "$output" ]]; then
				printf '%s' "$output"
				return 0
			fi
		fi
		sleep 3
	done

	return 1
}

retry_cmd()
{
	local attempts="$1"
	shift
	local i

	for ((i = 1; i <= attempts; i++)); do
		if "$@" >/dev/null 2>&1; then
			return 0
		fi
		sleep 3
	done

	return 1
}

usage_check()
{
	[[ -n "$SNAPSHOT_ID" ]] || usage
	[[ "$RUNS" =~ ^[0-9]+$ ]] || die "runs must be an integer"
	(( RUNS >= 2 )) || die "runs must be at least 2"
}

session_state_raw()
{
	dhv director show "$1" | awk '/^state:/{print $2}'
}

session_state_with_destroyed_raw()
{
	dhv director show --include-destroyed "$1" | awk '/^state:/{print $2}'
}

show_value_raw()
{
	local session="$1"
	local key="$2"

	dhv director show "$session" 2>/dev/null |
	    awk -v key="$key" '$1 == key":" {print $2}'
}

wait_for_state()
{
	local session="$1"
	local target_state="$2"
	local timeout="${3:-180}"
	local i state

	state="unknown"
	for ((i = 0; i < timeout; i++)); do
		state=$(session_state_raw "$session" 2>/dev/null || true)
		if [[ "$state" == "$target_state" ]]; then
			return 0
		fi
		sleep "$STATE_POLL_SECONDS"
	done

	die "timeout waiting for session $session to reach state $target_state (last: $state)"
}

get_current_stop_seq()
{
	retry_output 5 show_value_raw "$1" "current_stop_seq" || true
}

get_current_branch_count()
{
	retry_output 5 show_value_raw "$1" "current_branch_count" || true
}

get_current_probe_id()
{
	retry_output 5 show_value_raw "$1" "current_probe_id" || true
}

get_vm_id()
{
	retry_output 5 show_value_raw "$1" "vm_id" || true
}

get_workspace()
{
	retry_output 5 show_value_raw "$1" "workspace" || true
}

list_live_runtime_sessions_raw()
{
	dhv director list --include-destroyed 2>/dev/null |
	    awk 'NR > 1 && ($3 == "paused" || $3 == "running") {
		print $1, $3, $5
	    }'
}

verify_no_live_runtime()
{
	local live_sessions session state source

	live_sessions=$(list_live_runtime_sessions_raw || true)
	[[ -z "$live_sessions" ]] && return 0

	echo "ERROR: another director session already has a live runtime; destroy it before running this script:" >&2
	while read -r session state source; do
		[[ -n "$session" ]] || continue
		echo "  $session (state: $state, source: $source)" >&2
	done <<< "$live_sessions"
	echo "Use: dhv director destroy <session-id>" >&2
	exit 1
}

snapshot_field_from_output()
{
	local output="$1"
	local field="$2"

	awk -v field="$field" '$1 == field":" {print $2}' <<< "$output"
}

snapshot_path_for_session()
{
	local workspace="$1"
	local session="$2"
	local snap_id="$3"

	echo "${SERVER_WORKSPACES_BASE}/${workspace}/director-snapshots/${session}/snapshot-${snap_id}"
}

hash_snapshot_path_raw()
{
	local path="$1"

	ssh "$SSH_HOST" "
		if [ ! -f '$path' ]; then
			echo 'MISSING:$path' >&2
			exit 1
		fi
		mem_hash=\$(sha256sum '$path' | awk '{print \$1}')
		kern_hash='none'
		if [ -f '$path.kern' ]; then
			kern_hash=\$(sha256sum '$path.kern' | awk '{print \$1}')
		fi
		echo \"mem_hash=\$mem_hash kern_hash=\$kern_hash\"
	"
}

hash_snapshot_path()
{
	local path="$1"
	local hashes

	hashes=$(retry_output 10 hash_snapshot_path_raw "$path" || true)
	if [[ -n "$hashes" ]]; then
		echo "$hashes"
		return 0
	fi
	die "failed to hash snapshot path $path"
}

first_diff_offset_raw()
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

first_diff_offset()
{
	retry_output 5 first_diff_offset_raw "$1" "$2" "$3" ||
	    die "failed to compare snapshot files"
}

parse_hash_field()
{
	local hashes="$1"
	local field="$2"

	echo "$hashes" | grep -oE "${field}=[a-f0-9]+|${field}=none" |
	    cut -d= -f2
}

create_session_from_snapshot_raw()
{
	dhv director create --snapshot-id "$1" 2>/dev/null |
	    awk '/^session_id:/{print $2}'
}

list_created_sessions_from_snapshot_raw()
{
	local snapshot_id="$1"

	dhv director list --include-destroyed 2>/dev/null |
	    awk -v src="snapshot:${snapshot_id}" '$3 == "created" && $NF == src {print $1}'
}

claim_session_id()
{
	CLAIMED_CREATED_SESSION_IDS+="$1"$'\n'
}

session_id_is_claimed()
{
	[[ "$CLAIMED_CREATED_SESSION_IDS" == *$'\n'"$1"$'\n'* ]]
}

claim_untracked_created_session()
{
	local snapshot_id="$1"
	local session

	while IFS= read -r session; do
		[[ -n "$session" ]] || continue
		if ! session_id_is_claimed "$session"; then
			claim_session_id "$session"
			echo "$session"
			return 0
		fi
	done < <(list_created_sessions_from_snapshot_raw "$snapshot_id" || true)

	return 1
}

reserve_existing_created_sessions()
{
	local snapshot_id="$1"
	local session

	while IFS= read -r session; do
		[[ -n "$session" ]] || continue
		claim_session_id "$session"
	done < <(list_created_sessions_from_snapshot_raw "$snapshot_id" || true)
}

create_session_from_snapshot()
{
	local snapshot_id="$1"
	local attempt session

	for ((attempt = 1; attempt <= 12; attempt++)); do
		session=$(create_session_from_snapshot_raw "$snapshot_id" 2>/dev/null || true)
		if [[ -n "$session" ]]; then
			claim_session_id "$session"
			echo "$session"
			return 0
		fi
		session=$(claim_untracked_created_session "$snapshot_id" || true)
		if [[ -n "$session" ]]; then
			echo "$session"
			return 0
		fi
		sleep 3
	done

	die "failed to create session from snapshot $snapshot_id"
}

start_session()
{
	local session="$1"
	local attempt state output last_error

	last_error=""

	for ((attempt = 1; attempt <= 10; attempt++)); do
		state=$(session_state_raw "$session" 2>/dev/null || true)
		if [[ "$state" == "Running" || "$state" == "Paused" ||
		    "$state" == "Exited" ]]; then
			return 0
		fi
		if output=$(dhv director start "$session" 2>&1 >/dev/null); then
			return 0
		fi
		last_error="$output"
		if [[ "$last_error" == *"still has a live runtime"* ]]; then
			die "failed to start director session $session: $last_error"
		fi
		sleep 2
	done

	state=$(session_state_raw "$session" 2>/dev/null || true)
	if [[ "$state" == "Running" || "$state" == "Paused" ||
	    "$state" == "Exited" ]]; then
		return 0
	fi
	if [[ -n "$last_error" ]]; then
		die "failed to start director session $session: $last_error"
	fi
	die "failed to start director session $session"
}

resume_session()
{
	local session="$1"
	local expected_stop_seq="$2"
	local attempt state current_stop_seq

	for ((attempt = 1; attempt <= 10; attempt++)); do
		if dhv director resume "$session" --expected-stop-seq "$expected_stop_seq" \
		    >/dev/null 2>&1; then
			return 0
		fi
		state=$(session_state_raw "$session" 2>/dev/null || true)
		if [[ "$state" == "Running" ]]; then
			return 0
		fi
		current_stop_seq=$(get_current_stop_seq "$session")
		if [[ -n "$current_stop_seq" &&
		    "$current_stop_seq" != "$expected_stop_seq" ]]; then
			return 0
		fi
		sleep 2
	done

	die "failed to resume director session $session"
}

snapshot_session_raw()
{
	local session="$1"
	local name="$2"

	dhv director snapshot create "$session" --name "$name" 2>/dev/null
}

snapshot_session()
{
	local session="$1"
	local name="$2"
	local output snapshot_id branch_count probe_id

	output=$(retry_output 10 snapshot_session_raw "$session" "$name" || true)
	if [[ -n "$output" ]]; then
		snapshot_id=$(snapshot_field_from_output "$output" snapshot_id)
		branch_count=$(snapshot_field_from_output "$output" branch_count)
		probe_id=$(snapshot_field_from_output "$output" probe_id)
		if [[ -n "$snapshot_id" && -n "$branch_count" &&
		    -n "$probe_id" ]]; then
			echo "$snapshot_id $branch_count $probe_id"
			return 0
		fi
	fi
	die "failed to snapshot final state for $session"
}

destroy_session()
{
	local session="${1:-}"
	local attempt state

	[[ -n "$session" ]] || return 0
	for ((attempt = 1; attempt <= 10; attempt++)); do
		if dhv director destroy "$session" >/dev/null 2>&1; then
			state=$(session_state_with_destroyed_raw "$session" 2>/dev/null || true)
			if [[ "$state" == "Destroyed" ]]; then
				return 0
			fi
		else
			state=$(session_state_with_destroyed_raw "$session" 2>/dev/null || true)
			if [[ "$state" == "Destroyed" ]]; then
				return 0
			fi
		fi
		sleep 2
	done

	state=$(session_state_with_destroyed_raw "$session" 2>/dev/null || true)
	if [[ "$state" != "Destroyed" ]]; then
		die "failed to destroy director session $session"
	fi
}

vm_process_present_raw()
{
	local vm_id="$1"

	ssh -o ConnectTimeout=5 "$SSH_HOST" "
		ps -axo command= | awk 'index(\$0, \"bhyve: ${vm_id} \" ) > 0 { found = 1 } END { exit(found ? 0 : 1) }'
	"
}

settle_after_destroy()
{
	local session="$1"
	local vm_id="$2"
	local timeout="${3:-60}"
	local i state

	for ((i = 0; i < timeout; i++)); do
		state=$(session_state_with_destroyed_raw "$session" 2>/dev/null || true)
		if [[ "$state" == "Destroyed" ]]; then
			if ! retry_cmd 2 vm_process_present_raw "$vm_id"; then
				return 0
			fi
		fi
		sleep 2
	done

	die "timeout waiting for destroyed session $session and runtime $vm_id to settle"
}

cleanup_active_session()
{
	local session="$ACTIVE_SESSION"
	local vm_id="$ACTIVE_VM_ID"
	local attempt state

	[[ -n "$session" ]] || return 0

	for ((attempt = 1; attempt <= 10; attempt++)); do
		dhv director destroy "$session" >/dev/null 2>&1 || true
		state=$(session_state_with_destroyed_raw "$session" 2>/dev/null || true)
		if [[ "$state" == "Destroyed" ]]; then
			break
		fi
		sleep 2
	done

	if [[ "$state" != "Destroyed" ]]; then
		echo "WARNING: failed to destroy session $session during cleanup" >&2
	fi

	if [[ -n "$vm_id" ]]; then
		for ((attempt = 1; attempt <= 30; attempt++)); do
			if ! retry_cmd 2 vm_process_present_raw "$vm_id"; then
				break
			fi
			sleep 2
		done
		if retry_cmd 2 vm_process_present_raw "$vm_id"; then
			echo "WARNING: runtime $vm_id still present after cleanup" >&2
		fi
	fi

	ACTIVE_SESSION=""
	ACTIVE_VM_ID=""
}

cleanup_on_exit()
{
	local status="$1"

	trap - EXIT INT TERM
	if [[ -n "$ACTIVE_SESSION" ]]; then
		echo "Cleaning up session $ACTIVE_SESSION" >&2
		cleanup_active_session
	fi
	exit "$status"
}

copy_snapshot_to_safe_path()
{
	local source_path="$1"
	local label="$2"
	local safe_dir="/home/peter/${TEST_NAME}-${label}-$$"

	if ! retry_cmd 5 ssh "$SSH_HOST" "
		mkdir -p '$safe_dir'
		cp '$source_path' '$safe_dir/mem'
		if [ -f '$source_path.kern' ]; then
			cp '$source_path.kern' '$safe_dir/mem.kern'
		fi
		if [ -f '$source_path.meta' ]; then
			cp '$source_path.meta' '$safe_dir/mem.meta'
		fi
	"; then
		die "failed to copy snapshot to safe path"
	fi
	echo "$safe_dir/mem"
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
	local path hashes

	path=$(get_var "${prefix}_PATH")
	[[ -n "$path" ]] || die "missing snapshot path for ${prefix}"
	hashes=$(hash_snapshot_path "$path")
	printf -v "${prefix}_SESSION" '%s' "$session"
	printf -v "${prefix}_MEM_HASH" '%s' "$(parse_hash_field "$hashes" mem_hash)"
	printf -v "${prefix}_KERN_HASH" '%s' "$(parse_hash_field "$hashes" kern_hash)"

	echo "  Snapshot: $(get_var "${prefix}_SNAP")"
	echo "  Path: $path"
	echo "  Final probe_id: $(get_var "${prefix}_PROBE")"
	echo "  Final branch_count: $(get_var "${prefix}_BRANCH")"
	echo "  $hashes"
}

run_once()
{
	local prefix="$1"
	local index="$2"
	local session="$3"
	local seq1 snapshot_info snap_id snap_path vm_id workspace snapshot_name
	local final_branch final_probe

	echo "=== RUN $index ==="
	echo "Session: $session"
	workspace=$(get_workspace "$session")
	[[ -n "$workspace" ]] || die "failed to read workspace for $session"
	start_session "$session"
	wait_for_state "$session" "Paused"
	seq1=$(get_current_stop_seq "$session")
	[[ -n "$seq1" ]] || die "failed to read ready stop sequence for $session"
	vm_id=$(get_vm_id "$session")
	[[ -n "$vm_id" ]] || die "failed to read vm_id for $session"
	ACTIVE_VM_ID="$vm_id"
	resume_session "$session" "$seq1"
	wait_for_state "$session" "Paused"
	snapshot_name="${SNAPSHOT_NAME_PREFIX}-${index}-final"
	snapshot_info=$(snapshot_session "$session" "$snapshot_name")
	read -r snap_id final_branch final_probe <<< "$snapshot_info"
	snap_path=$(snapshot_path_for_session "$workspace" "$session" "$snap_id")
	if [[ "$final_probe" != "2" ]]; then
		die "expected final probe_id=2 for session $session, got '${final_probe:-missing}'"
	fi
	printf -v "${prefix}_SESSION" '%s' "$session"
	printf -v "${prefix}_SNAP" '%s' "$snap_id"
	printf -v "${prefix}_PATH" '%s' "$snap_path"
	printf -v "${prefix}_BRANCH" '%s' "$final_branch"
	printf -v "${prefix}_PROBE" '%s' "$final_probe"
	printf -v "${prefix}_VM_ID" '%s' "$vm_id"
	store_result "$prefix" "$session"
}

compare_prefixes()
{
	local left="$1"
	local right="$2"
	local label="$3"
	local pass=1 diff
	local left_branch right_branch left_probe right_probe
	local left_mem right_mem left_kern right_kern
	local left_path right_path

	left_branch=$(get_var "${left}_BRANCH")
	right_branch=$(get_var "${right}_BRANCH")
	left_probe=$(get_var "${left}_PROBE")
	right_probe=$(get_var "${right}_PROBE")
	left_mem=$(get_var "${left}_MEM_HASH")
	right_mem=$(get_var "${right}_MEM_HASH")
	left_kern=$(get_var "${left}_KERN_HASH")
	right_kern=$(get_var "${right}_KERN_HASH")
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
		diff=$(first_diff_offset "$left_path" "$right_path" "")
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

	if [[ "$pass" == "1" ]]; then
		echo "PASS: branch count, probe, memory, and .kern match"
	fi
	return $((1 - pass))
}

verify_access()
{
	if ! retry_cmd 5 ssh -o ConnectTimeout=5 "$SSH_HOST" true; then
		die "cannot ssh to $SSH_HOST"
	fi
}

main()
{
	local i prefix baseline_prefix session
	local pass=0

	usage_check
	cd "$REPO_ROOT"
	trap 'cleanup_on_exit $?' EXIT
	trap 'cleanup_on_exit 130' INT TERM

	echo "Snapshot: $SNAPSHOT_ID"
	echo "Runs:     $RUNS"
	verify_access
	verify_no_live_runtime
	reserve_existing_created_sessions "$SNAPSHOT_ID"

	for ((i = 1; i <= RUNS; i++)); do
		prefix="RUN_${i}"
		session=$(create_session_from_snapshot "$SNAPSHOT_ID")
		ACTIVE_SESSION="$session"
		ACTIVE_VM_ID=""
		printf -v "${prefix}_SESSION" '%s' "$session"
		run_once "$prefix" "$i" "$(get_var "${prefix}_SESSION")"
		destroy_session "$(get_var "${prefix}_SESSION")"
		settle_after_destroy "$(get_var "${prefix}_SESSION")" \
		    "$(get_var "${prefix}_VM_ID")"
		ACTIVE_SESSION=""
		ACTIVE_VM_ID=""
	done

	baseline_prefix="RUN_1"
	for ((i = 2; i <= RUNS; i++)); do
		prefix="RUN_${i}"
		if ! compare_prefixes "$baseline_prefix" "$prefix" \
		    "run 1 vs run $i"; then
			pass=1
		fi
	done

	exit "$pass"
}

main "$@"
