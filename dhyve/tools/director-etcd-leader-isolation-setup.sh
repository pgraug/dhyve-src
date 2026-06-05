#!/bin/bash
set -euo pipefail

DEFAULT_ARTIFACT_NAME="director-etcd-leader-isolation"
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
REPO_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
DEFAULT_LAYER_DIR="$REPO_ROOT/../dhyve-guest/test-layers/director-etcd-leader-isolation"
DEFAULT_IMAGE_PATH="$REPO_ROOT/../dhyve-guest/director-etcd-leader-isolation.xfs.img"

ARTIFACT_NAME="${1:-$DEFAULT_ARTIFACT_NAME}"
IMAGE_PATH="${2:-$DEFAULT_IMAGE_PATH}"
LAYER_DIR="$DEFAULT_LAYER_DIR"

die()
{
	echo "ERROR: $*" >&2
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

session_state_raw()
{
	dhv director show "$1" | awk '/^state:/{print $2}'
}

wait_for_state()
{
	local session="$1"
	local target_state="$2"
	local timeout="${3:-300}"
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

get_last_stop_seq()
{
	retry_output 5 history_value_raw "$1" "stop_seq" || true
}

get_last_probe_id()
{
	retry_output 5 history_value_raw "$1" "probe_id" || true
}

build_layer()
{
	dhv director build "$LAYER_DIR" --output "$IMAGE_PATH"
}

upload_artifact_raw()
{
	dhv director artifact upload "$ARTIFACT_NAME" --test-image "$IMAGE_PATH" 2>/dev/null |
	    awk '/^artifact_id:/{print $2}'
}

upload_artifact()
{
	retry_output 5 upload_artifact_raw ||
	    die "failed to upload director artifact"
}

create_session_raw()
{
	dhv director create --artifact-id "$1" 2>/dev/null |
	    awk '/^session_id:/{print $2}'
}

create_session()
{
	retry_output 5 create_session_raw "$1" ||
	    die "failed to create director session"
}

start_session()
{
	retry_cmd 5 dhv director start "$1" ||
	    die "failed to start director session $1"
}

destroy_session()
{
	retry_cmd 5 dhv director destroy "$1" ||
	    die "failed to destroy director session $1"
}

snapshot_session_raw()
{
	local session="$1"
	local name="$2"

	dhv director snapshot create "$session" --name "$name" 2>/dev/null |
	    awk '/^snapshot_id:/{print $2}'
}

snapshot_session()
{
	retry_output 5 snapshot_session_raw "$1" "$2" ||
	    die "failed to create snapshot '$2' for $1"
}

main()
{
	local artifact_id session stop_seq probe_id snapshot_id

	cd "$REPO_ROOT"

	echo "Artifact name: $ARTIFACT_NAME"
	echo "Layer dir:      $LAYER_DIR"
	echo "Image path:     $IMAGE_PATH"

	build_layer
	artifact_id=$(upload_artifact)
	session=$(create_session "$artifact_id")

	echo "Session: $session"
	start_session "$session"
	wait_for_state "$session" "Paused"

	stop_seq=$(get_last_stop_seq "$session")
	probe_id=$(get_last_probe_id "$session")
	[[ -n "$stop_seq" ]] || die "failed to read ready stop sequence"
	[[ "$probe_id" == "1" ]] || die "expected ready probe_id=1, got '${probe_id:-missing}'"

	snapshot_id=$(snapshot_session "$session" "director-etcd-leader-isolation-ready")
	destroy_session "$session"

	echo ""
	echo "Ready snapshot created."
	echo "artifact_id: $artifact_id"
	echo "session_id:  $session"
	echo "stop_seq:    $stop_seq"
	echo "probe_id:    $probe_id"
	echo "snapshot_id: $snapshot_id"
	echo "session_destroyed: yes"
	echo ""
	echo "Next step:"
	echo "  ./tools/director-etcd-leader-isolation-repeat.sh $snapshot_id"
}

main "$@"
