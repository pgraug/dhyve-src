#!/bin/sh

set -eu

echo "director-smoke: booted"
echo "director-smoke: signalling ready"
/usr/local/bin/vmcall_probe ready 1 0

echo "director-smoke: resumed after ready"
echo "director-smoke: signalling stop"
/usr/local/bin/vmcall_probe stop 2 0

echo "director-smoke: resumed after stop"
echo "director-smoke: exiting cleanly"
exec /usr/local/bin/vmcall_exit 0
