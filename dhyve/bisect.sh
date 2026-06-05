#!/bin/sh
# SPDX-License-Identifier: BSD-2-Clause

set -u

usage() {
	printf 'Usage: %s <start> <end>\n' "$0" >&2
	printf '  <start> must be a known matching branch count\n' >&2
	printf '  <end> must be a known diverging branch count\n' >&2
	exit 1
}

is_integer() {
	case "$1" in
	''|*[!0-9]*)
		return 1
		;;
	*)
		return 0
		;;
	esac
}

extract_test_id() {
	printf '%s\n' "$1" |
	    sed -n 's/^Done (test_id: \([^,]*\), exit_code: .*$/\1/p' |
	    sed -n '1p'
}

run_test() {
	branch_count=$1
	dhv test --runs 10 --fail-fast-on-divergence --max-branches "$branch_count" --timeout 120 2>&1
}

bisect_range() {
	start=$1
	end=$2
	diff=$((end - start))

	if [ "$diff" -le 1 ]; then
		printf 'done: last matching=%s first diverging=%s\n' "$start" "$end"
		return 0
	fi

	mid=$(((start + end) / 2))
	printf 'testing: start=%s mid=%s end=%s diff=%s\n' \
	    "$start" "$mid" "$end" "$diff"

	start_time=$(date +%s)
	output=$(run_test "$mid")
	end_time=$(date +%s)
	elapsed=$((end_time - start_time))
	test_id=$(extract_test_id "$output")
	if [ -z "$test_id" ]; then
		test_id=unknown
	fi

	if printf '%s\n' "$output" | grep -q 'outcome: Cancelled'; then
		printf 'result: cancelled (test_id: %s, elapsed: %ss) -> resume with %s %s\n' \
		    "$test_id" "$elapsed" "$start" "$end"
		return 2
	fi

	if printf '%s\n' "$output" | grep -q 'outcome: Fail'; then
		printf 'result: fail (test_id: %s, elapsed: %ss) -> go left [%s, %s]\n' \
		    "$test_id" "$elapsed" "$start" "$mid"
		bisect_range "$start" "$mid"
		return $?
	fi

	if printf '%s\n' "$output" | grep -q 'outcome: Pass'; then
		printf 'result: pass (test_id: %s, elapsed: %ss) -> go right [%s, %s]\n' \
		    "$test_id" "$elapsed" "$mid" "$end"
		bisect_range "$mid" "$end"
		return $?
	fi

	printf 'result: unexpected dhv output for %s\n' "$mid" >&2
	printf '%s\n' "$output" >&2
	return 1
}

if [ "$#" -ne 2 ]; then
	usage
fi

if ! is_integer "$1" || ! is_integer "$2"; then
	printf 'Error: start and end must be integers\n' >&2
	usage
fi

start=$1
end=$2

if [ "$start" -ge "$end" ]; then
	printf 'Error: start must be less than end\n' >&2
	exit 1
fi

bisect_range "$start" "$end"
exit $?
