#!/bin/sh
cat /test/init.sh
echo "---"
cat /etc/inittab
exec /usr/local/bin/vmcall_exit 0
