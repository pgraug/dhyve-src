# director-dining-philosophers

Director-compatible variant of `dining-philosophers`.

Behavior:

1. starts containerd and the compose workload
2. waits for the table and all philosopher readiness files
3. emits `vmcall_probe ready 1 0`
4. after director resumes the VM, creates `/sync/start`
5. waits for the simulation to complete
6. emits `vmcall_probe stop 2 0`
7. exits cleanly

This keeps the snapshot boundary after container startup but before the
application workload begins.
