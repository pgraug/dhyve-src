#!/bin/sh
# Basic test layer - confirms test disk mounts and executes

echo "========================================"
echo "DHYVE TEST LAYER: Hello World"
echo "========================================"
echo ""
echo "Test layer mounted at: /test"
echo "Current directory: $(pwd)"
echo "Process ID: $$"
echo ""
echo "Contents of /test:"
ls -la /test/
echo ""
echo "Test completed successfully!"
echo "Exiting VM with status 0..."
echo "========================================"

# Exit the VM cleanly via VMCALL_EXIT hypercall.
exec /usr/local/bin/vmcall_exit 0
