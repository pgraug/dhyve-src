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
cc -static -O2 -Wall -Wextra -o /work/process_net_probe /work/process_net_probe.c
strip /work/process_net_probe
chown -R "$(stat -c '%u:%g' /work)" /work/process_net_probe
'
