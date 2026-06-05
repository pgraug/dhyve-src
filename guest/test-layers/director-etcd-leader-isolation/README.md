# director-etcd-leader-isolation

Director-compatible variant of `etcd-leader-isolation`.

Behavior:

1. starts containerd and brings up the three-node etcd compose stack
2. emits `vmcall_probe ready 1 0` right before `phase=initial-election`
3. after director resumes the VM, runs the normal leader election and leader-isolation workload
4. emits `vmcall_probe stop 2 0` after the workload completes and before cleanup

This keeps the snapshot boundary after container startup but before the first
leader election.
