#!/bin/bash
set -euo pipefail

DEFAULT_CPU_ITERS=1000000000
DEFAULT_WAIT_ROUNDS=1000
DEFAULT_WAIT_SLEEP_US=5000
DEFAULT_RUNS=5
DEFAULT_LOG_TAIL=200
DIRECTOR_UART_SSH_HOST="root@ServerHost"
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
REPO_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
GUEST_ROOT=$(CDPATH= cd -- "$REPO_ROOT/../dhyve-guest" && pwd)
ACTIVE_SESSION=""
ACTIVE_VM_ID=""
TMP_DIR=""

MODE=""
RUNS="$DEFAULT_RUNS"
CPU_ITERS="$DEFAULT_CPU_ITERS"
WAIT_ROUNDS="$DEFAULT_WAIT_ROUNDS"
WAIT_SLEEP_US="$DEFAULT_WAIT_SLEEP_US"
ARTIFACT_NAME=""

die()
{
	echo "ERROR: $*" >&2
	exit 1
}

usage()
{
	cat <<'EOF'
Usage:
  ./tools/run-perf-director.sh cpu [options]
  ./tools/run-perf-director.sh wait [options]

Options:
  --runs N            Number of timed runs (default: 5)
  --cpu-iters N       CPU benchmark iterations (default: 1000000000)
  --wait-rounds N     Wait benchmark rounds (default: 1000)
  --wait-sleep-us N   Wait benchmark sleep per round in microseconds
                      (default: 5000)
  --artifact-name X   Director artifact name to upload

Notes:
  Run `dhv push` first so the server has the latest standard images.
  This script times only the warm paused->stopped window for each run.
EOF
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
		sleep 2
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
		sleep 2
	done

	return 1
}

now_ns()
{
	perl -MTime::HiRes=clock_gettime,CLOCK_MONOTONIC -e \
	    'print int(clock_gettime(CLOCK_MONOTONIC) * 1000000000)'
}

format_ns()
{
	awk -v ns="$1" 'BEGIN { printf "%.6f", ns / 1000000000 }'
}

show_value_raw()
{
	local session="$1"
	local key="$2"

	dhv director show "$session" 2>/dev/null |
	    awk -v key="$key" '$1 == key":" {print $2}'
}

session_state_raw()
{
	dhv director show "$1" | awk '/^state:/{print $2}'
}

session_state_with_destroyed_raw()
{
	dhv director show --include-destroyed "$1" | awk '/^state:/{print $2}'
}

history_value_raw()
{
	local session="$1"
	local key="$2"

	dhv director history "$session" 2>/dev/null |
	    grep 'stop_seq=' |
	    tail -1 |
	    grep -oE "${key}=[0-9]+" |
	    cut -d= -f2
}

history_last_stop_raw()
{
	local session="$1"
	local line probe_id stop_seq

	line=$(dhv director history "$session" 2>/dev/null |
	    grep 'stop_seq=' |
	    tail -1 || true)
	[[ -n "$line" ]] || return 1
	stop_seq=$(printf '%s\n' "$line" |
	    grep -oE 'stop_seq=[0-9]+' |
	    cut -d= -f2)
	probe_id=$(printf '%s\n' "$line" |
	    grep -oE 'probe_id=[0-9]+' |
	    cut -d= -f2)
	[[ -n "$stop_seq" && -n "$probe_id" ]] || return 1
	printf '%s %s' "$stop_seq" "$probe_id"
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
		sleep 1
	done

	die "timeout waiting for session $session to reach state $target_state (last: $state)"
}

get_current_stop_seq()
{
	retry_output 5 show_value_raw "$1" "current_stop_seq" || true
}

get_current_probe_id()
{
	retry_output 5 show_value_raw "$1" "current_probe_id" || true
}

get_last_stop_seq()
{
	retry_output 5 history_value_raw "$1" "stop_seq" || true
}

get_last_probe_id()
{
	retry_output 5 history_value_raw "$1" "probe_id" || true
}

wait_for_next_stop()
{
	local session="$1"
	local previous_stop_seq="$2"
	local timeout="${3:-180}"
	local fields i probe_id stop_seq

	for ((i = 0; i < timeout; i++)); do
		fields=$(history_last_stop_raw "$session" || true)
		if [[ -n "$fields" ]]; then
			read -r stop_seq probe_id <<< "$fields"
			if (( stop_seq > previous_stop_seq )); then
				printf '%s %s' "$stop_seq" "$probe_id"
				return 0
			fi
		fi
		sleep 1
	done

	return 1
}

get_vm_id()
{
	retry_output 5 show_value_raw "$1" "vm_id" || true
}

list_live_runtime_sessions_raw()
{
	dhv director list --include-destroyed 2>/dev/null |
	    awk 'NR > 1 && ($3 == "paused" || $3 == "running") {
		print $1, $3, $NF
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

upload_artifact_raw()
{
	dhv director artifact upload "$ARTIFACT_NAME" --test-image "$TMP_DIR/image.xfs.img" \
	    2>/dev/null | awk '/^artifact_id:/{print $2}'
}

upload_artifact()
{
	retry_output 5 upload_artifact_raw ||
	    die "failed to upload director artifact"
}

create_session()
{
	local artifact_id="$1"
	local attempt last_error output session

	last_error=""
	for ((attempt = 1; attempt <= 5; attempt++)); do
		if output=$(dhv director create --artifact-id "$artifact_id" 2>&1); then
			session=$(printf '%s\n' "$output" | awk '/^session_id:/{print $2}')
			if [[ -n "$session" ]]; then
				echo "$session"
				return 0
			fi
			last_error="unexpected create output: $output"
		else
			last_error="$output"
		fi
		sleep 2
	done

	if [[ -n "$last_error" ]]; then
		die "failed to create director session: $last_error"
	fi
	die "failed to create director session"
}

start_session()
{
	local session="$1"
	local attempt output state

	for ((attempt = 1; attempt <= 10; attempt++)); do
		state=$(session_state_raw "$session" 2>/dev/null || true)
		if [[ "$state" == "Running" || "$state" == "Paused" ||
		    "$state" == "Exited" ]]; then
			return 0
		fi
		if output=$(dhv director start "$session" 2>&1 >/dev/null); then
			return 0
		fi
		if [[ "$output" == *"still has a live runtime"* ]]; then
			die "failed to start director session $session: $output"
		fi
		sleep 2
	done

	die "failed to start director session $session"
}

resume_session()
{
	local session="$1"
	local expected_stop_seq="$2"
	local attempt current_stop_seq state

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

	ssh -o ConnectTimeout=5 "$DIRECTOR_UART_SSH_HOST" "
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
	local attempt session state vm_id

	session="$ACTIVE_SESSION"
	vm_id="$ACTIVE_VM_ID"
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
	cleanup_active_session
	if [[ -n "$TMP_DIR" && -d "$TMP_DIR" ]]; then
		rm -rf "$TMP_DIR"
	fi
	exit "$status"
}

parse_args()
{
	MODE="${1:-}"
	[[ -n "$MODE" ]] || usage
	shift || true

	case "$MODE" in
	cpu|wait)
		;;
	*)
		usage
		;;
	esac

	while (($# > 0)); do
		case "$1" in
		--runs)
			RUNS="$2"
			shift 2
			;;
		--cpu-iters)
			CPU_ITERS="$2"
			shift 2
			;;
		--wait-rounds)
			WAIT_ROUNDS="$2"
			shift 2
			;;
		--wait-sleep-us)
			WAIT_SLEEP_US="$2"
			shift 2
			;;
		--artifact-name)
			ARTIFACT_NAME="$2"
			shift 2
			;;
		-h|--help)
			usage
			;;
		*)
			die "unknown argument: $1"
			;;
		esac
	done

	[[ "$RUNS" =~ ^[0-9]+$ ]] || die "runs must be an integer"
	(( RUNS >= 1 )) || die "runs must be at least 1"
	[[ "$CPU_ITERS" =~ ^[0-9]+$ ]] || die "cpu-iters must be an integer"
	[[ "$WAIT_ROUNDS" =~ ^[0-9]+$ ]] || die "wait-rounds must be an integer"
	[[ "$WAIT_SLEEP_US" =~ ^[0-9]+$ ]] || die "wait-sleep-us must be an integer"

	if [[ -z "$ARTIFACT_NAME" ]]; then
		ARTIFACT_NAME="director-perf-${MODE}"
	fi
}

prepare_layer()
{
	local src_layer="$GUEST_ROOT/test-layers/director-perf-$MODE"
	local dst_layer
	local bench_args

	[[ -d "$src_layer" ]] || die "missing layer directory $src_layer"

	TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/director-perf-${MODE}.XXXXXX")
	dst_layer="$TMP_DIR/layer"
	mkdir "$dst_layer"
	cp -R "$src_layer/." "$dst_layer"

	case "$MODE" in
	cpu)
		bench_args="$CPU_ITERS"
		;;
	wait)
		bench_args="$WAIT_ROUNDS $WAIT_SLEEP_US"
		;;
	esac

	printf 'BENCH_ARGS="%s"\n' "$bench_args" > "$dst_layer/bench.conf"
	dhv director build "$dst_layer" --output "$TMP_DIR/image.xfs.img"
}

fetch_result_line()
{
	local session="$1"
	local uart_path
	local uart_logs

	uart_path="/tmp/dhvd/director-${session}/uart.log"
	uart_logs=$(ssh "$DIRECTOR_UART_SSH_HOST" "cat '$uart_path'" 2>/dev/null || true)
	printf '%s\n' "$uart_logs" | grep 'DIRECTOR_PERF_RESULT' | tail -1 || true
}

show_debug_logs()
{
	local session="$1"
	local uart_path

	uart_path="/tmp/dhvd/director-${session}/uart.log"
	echo "debug: dhv director logs --tail $DEFAULT_LOG_TAIL $session" >&2
	dhv director logs --tail "$DEFAULT_LOG_TAIL" "$session" >&2 || true
	echo "debug: ssh $DIRECTOR_UART_SSH_HOST \"cat '$uart_path'\"" >&2
	ssh "$DIRECTOR_UART_SSH_HOST" "cat '$uart_path'" >&2 || true
}

RUN_ELAPSED_NS=""

run_once()
{
	local artifact_id="$1"
	local run_index="$2"
	local end_ns elapsed_ns fields final_probe ready_probe result_line session
	local start_ns vm_id
	local final_stop_seq stop_seq

	session=$(create_session "$artifact_id")
	ACTIVE_SESSION="$session"
	ACTIVE_VM_ID=""

	start_session "$session"
	wait_for_state "$session" "Paused"
	fields=$(wait_for_next_stop "$session" 0 30) ||
	    die "failed to read ready stop for $session"
	read -r stop_seq ready_probe <<< "$fields"
	[[ "$ready_probe" == "1" ]] ||
	    die "expected ready probe_id=1 for $session, got '${ready_probe:-missing}'"

	vm_id=$(get_vm_id "$session")
	[[ -n "$vm_id" ]] || die "failed to read vm_id for $session"
	ACTIVE_VM_ID="$vm_id"
	start_ns=$(now_ns)
	resume_session "$session" "$stop_seq"
	wait_for_state "$session" "Paused"
	end_ns=$(now_ns)
	elapsed_ns=$((end_ns - start_ns))
	fields=$(wait_for_next_stop "$session" "$stop_seq" 30) ||
	    die "failed to read final stop sequence for $session"
	read -r final_stop_seq final_probe <<< "$fields"
	[[ "$final_probe" == "2" ]] ||
	    die "expected final probe_id=2 for $session, got '${final_probe:-missing}'"
	result_line=$(fetch_result_line "$session")
	if [[ -z "$result_line" ]]; then
		show_debug_logs "$session"
		die "failed to find benchmark result in uart log for $session"
	fi

	echo "run=$run_index session=$session elapsed_ns=$elapsed_ns elapsed_s=$(format_ns "$elapsed_ns")"
	echo "$result_line"
	RUN_ELAPSED_NS="$elapsed_ns"

	destroy_session "$session"
	settle_after_destroy "$session" "$vm_id"
	ACTIVE_SESSION=""
	ACTIVE_VM_ID=""
}

print_summary()
{
	local count="$1"
	local total_ns="$2"
	local min_ns="$3"
	local max_ns="$4"
	local avg_ns

	avg_ns=$((total_ns / count))
	echo ""
	echo "summary mode=$MODE runs=$count"
	echo "summary avg_ns=$avg_ns avg_s=$(format_ns "$avg_ns")"
	echo "summary min_ns=$min_ns min_s=$(format_ns "$min_ns")"
	echo "summary max_ns=$max_ns max_s=$(format_ns "$max_ns")"
}

main()
{
	local artifact_id elapsed_ns i max_ns min_ns total_ns

	parse_args "$@"
	cd "$REPO_ROOT"
	trap 'cleanup_on_exit $?' EXIT
	trap 'cleanup_on_exit 130' INT TERM

	verify_no_live_runtime
	prepare_layer
	artifact_id=$(upload_artifact)

	echo "mode=$MODE artifact_id=$artifact_id runs=$RUNS"
	if [[ "$MODE" == "cpu" ]]; then
		echo "cpu_iterations=$CPU_ITERS"
	else
		echo "wait_rounds=$WAIT_ROUNDS wait_sleep_us=$WAIT_SLEEP_US"
	fi

	total_ns=0
	min_ns=0
	max_ns=0
	for ((i = 1; i <= RUNS; i++)); do
		run_once "$artifact_id" "$i"
		elapsed_ns="$RUN_ELAPSED_NS"
		total_ns=$((total_ns + elapsed_ns))
		if ((min_ns == 0 || elapsed_ns < min_ns)); then
			min_ns=$elapsed_ns
		fi
		if ((elapsed_ns > max_ns)); then
			max_ns=$elapsed_ns
		fi
	done

	print_summary "$RUNS" "$total_ns" "$min_ns" "$max_ns"
}

main "$@"
