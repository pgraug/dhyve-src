#!/bin/sh
set -eu

echo 0 > /proc/sys/kernel/randomize_va_space
exec /test/probe_loop
