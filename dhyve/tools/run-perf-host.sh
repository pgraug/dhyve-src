#!/bin/bash
set -euo pipefail

DEFAULT_RUNS=5
RUNS="$DEFAULT_RUNS"
LABEL="host"
BENCH=""

die()
{
	echo "ERROR: $*" >&2
	exit 1
}

usage()
{
	cat <<'EOF'
Usage:
  ./tools/run-perf-host.sh --bench /path/to/bench [options] -- [bench args...]

Options:
  --bench PATH    Path to the already-built FreeBSD benchmark executable
  --label NAME    Label shown in output (default: host)
  --runs N        Number of runs (default: 5)
  --help          Show this help

Compile guide on the FreeBSD server:
  cc -O2 -Wall -Wextra -o /tmp/bench-cpu /path/to/director-perf-cpu/bench.c
  cc -O2 -Wall -Wextra -o /tmp/bench-wait /path/to/director-perf-wait/bench.c

Suggested benchmark parameters:
  CPU workload:   1000000000
  Wait workload:  1000 5000

Examples:
  ./tools/run-perf-host.sh --label cpu --bench /tmp/bench-cpu -- 1000000000
  ./tools/run-perf-host.sh --label wait --bench /tmp/bench-wait -- 1000 5000
EOF
	exit 1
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

RUN_ELAPSED_NS=""

parse_args()
{
	while (($# > 0)); do
		case "$1" in
		--bench)
			BENCH="$2"
			shift 2
			;;
		--label)
			LABEL="$2"
			shift 2
			;;
		--runs)
			RUNS="$2"
			shift 2
			;;
		--help|-h)
			usage
			;;
		--)
			shift
			break
			;;
		*)
			die "unknown argument: $1"
			;;
		esac
	done

	[[ -n "$BENCH" ]] || usage
	[[ -x "$BENCH" ]] || die "benchmark is not executable: $BENCH"
	[[ "$RUNS" =~ ^[0-9]+$ ]] || die "runs must be an integer"
	(( RUNS >= 1 )) || die "runs must be at least 1"

	BENCH_ARGS=("$@")
}

run_once()
{
	local run_index="$1"
	local end_ns elapsed_ns output_file result_line start_ns status

	output_file=$(mktemp "${TMPDIR:-/tmp}/run-perf-host.XXXXXX")
	start_ns=$(now_ns)
	if "$BENCH" "${BENCH_ARGS[@]}" >"$output_file" 2>&1; then
		status=0
	else
		status=$?
	fi
	end_ns=$(now_ns)
	if ((status != 0)); then
		cat "$output_file" >&2
		rm -f "$output_file"
		die "benchmark failed with status $status"
	fi
	elapsed_ns=$((end_ns - start_ns))
	result_line=$(grep 'DIRECTOR_PERF_RESULT' "$output_file" | tail -1 || true)
	cat "$output_file"
	rm -f "$output_file"
	[[ -n "$result_line" ]] || die "benchmark output did not include DIRECTOR_PERF_RESULT"

	echo "run=$run_index label=$LABEL elapsed_ns=$elapsed_ns elapsed_s=$(format_ns "$elapsed_ns")"
	RUN_ELAPSED_NS="$elapsed_ns"
}

print_summary()
{
	local total_ns="$1"
	local min_ns="$2"
	local max_ns="$3"
	local avg_ns

	avg_ns=$((total_ns / RUNS))
	echo ""
	echo "summary label=$LABEL runs=$RUNS"
	echo "summary avg_ns=$avg_ns avg_s=$(format_ns "$avg_ns")"
	echo "summary min_ns=$min_ns min_s=$(format_ns "$min_ns")"
	echo "summary max_ns=$max_ns max_s=$(format_ns "$max_ns")"
}

main()
{
	local elapsed_ns i max_ns min_ns total_ns

	parse_args "$@"
	total_ns=0
	min_ns=0
	max_ns=0

	for ((i = 1; i <= RUNS; i++)); do
		run_once "$i"
		elapsed_ns="$RUN_ELAPSED_NS"
		total_ns=$((total_ns + elapsed_ns))
		if ((min_ns == 0 || elapsed_ns < min_ns)); then
			min_ns=$elapsed_ns
		fi
		if ((elapsed_ns > max_ns)); then
			max_ns=$elapsed_ns
		fi
	done

	print_summary "$total_ns" "$min_ns" "$max_ns"
}

main "$@"
