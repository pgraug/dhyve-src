#!/bin/sh
set -e

echo "director-payload-smoke: signalling ready with args"
/usr/local/bin/vmcall_probe ready 1 0 42 99

echo "director-payload-smoke: resumed after ready"
echo "director-payload-smoke: signalling stop with args"
/usr/local/bin/vmcall_probe stop 2 0 123 456

echo "director-payload-smoke: resumed after stop"
