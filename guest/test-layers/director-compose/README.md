# director-compose

Generic non-debug container workload layer for `dhv director`.

Expected contents in this directory before building the test-layer image:

- `compose.yaml`
- `ready`
  - text file whose contents are the guest-visible readiness marker path to
    wait for, for example `/run/director/app.ready`
- `images/*.tar`
  - one or more OCI image tarballs to import with `nerdctl load`
- optional `network.conflist`
  - copied into `/etc/cni/net.d/` when present

The guest runtime:

1. starts `containerd`
2. loads all `images/*.tar`
3. runs `nerdctl compose up -d`
4. waits for the file path named in `ready` to appear
5. emits `vmcall_probe ready`
6. stays alive for director control

This layer intentionally avoids the debug-heavy logging and smoke assertions in
the existing `nerdctl-compose-*` test layers.
