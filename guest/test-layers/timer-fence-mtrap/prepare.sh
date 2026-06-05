#!/bin/sh

set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)

docker run --rm \
	--platform linux/amd64 \
	-v "$SCRIPT_DIR:/work" \
	alpine:3.21 \
	sh -c '
	set -eu
	apk add --no-cache build-base musl-dev linux-headers
	cc -static -O2 -Wall -Wextra -o /work/busy_spin /work/busy_spin.c
	cc -static -O2 -Wall -Wextra -o /work/delayed_kill /work/delayed_kill.c
	cc -static -O2 -Wall -Wextra -o /work/page_touch /work/page_touch.c
	strip /work/busy_spin
	strip /work/delayed_kill
	strip /work/page_touch
	chown -R "$(stat -c '%u:%g' /work)" /work/busy_spin /work/delayed_kill /work/page_touch
	'
