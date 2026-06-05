# dhyve-guest

Build scripts and kernel package for the Alpine Linux guest used in
dhyve deterministic simulation testing.

## Overview

This repo builds all guest artifacts needed to boot an Alpine Linux VM
under the dhyve deterministic hypervisor. The guest runs in **diskless
(live RAM) mode**: there is no persistent root disk. The base Alpine
filesystem is a read-only XFS image exposed to the guest as PMEM; an
overlayfs writable tmpfs layer sits on top, making the running system fully
RAM-resident. An optional per-test XFS image is exposed as a second PMEM
device and mounted at `/test`.

### Artifacts

| File | Purpose | Passed to bhyve as |
|---|---|---|
| `vmlinuz-dhyve` | Linux kernel with determinism patches | `-o linux.kernel=` |
| `initramfs-dhyve` | Initramfs with custom `/init` + pmem/xfs/overlay support | `-o linux.initrd=` |
| `alpine-base.xfs.img` | Alpine 3.21 rootfs XFS image (lower overlay layer) | `/dev/pmem0` (PMEM, ro) |
| `<name>.xfs.img` | Per-test XFS image (mounted at `/test`) | `/dev/pmem1` (PMEM, ro) |

### Boot sequence

1. bhyve loads `vmlinuz-dhyve` + `initramfs-dhyve` via Linux direct-boot
2. Custom `/init` in the initramfs:
   - Loads PMEM/XFS/overlay support (`nd_pmem`, `xfs`, `overlay`)
   - Mounts `/dev/pmem0` (Alpine base XFS image) as the lower overlay layer
   - Mounts `/dev/pmem1` (test XFS image) read-only at `/test` (if present)
   - Creates tmpfs upper layer; sets up overlayfs → `/newroot`
   - `switch_root /newroot /sbin/init`
3. Alpine's busybox init reads `/etc/inittab`, which runs `/test/init.sh`
4. `/test/init.sh` does its work, then calls `vmcall_exit` to exit the VM

## Files

| File/Directory | Purpose |
|---|---|
| `kernel/linux-dhyve/APKBUILD` | Alpine kernel package build script (fork of `linux-lts`) |
| `kernel/linux-dhyve/dhyve.config` | Determinism config fragment applied on top of Alpine's `virt` config |
| `kernel/linux-dhyve/0001-dhyve-determinism.patch` | Kconfig + tlbflush patches for determinism |
| `kernel/packages/` | Built APK output (produced by `build_kernel.sh`) |
| `initramfs-init` | Custom `/init` script bundled into `initramfs-dhyve` |
| `build_kernel.sh` | Build `linux-dhyve` APK using abuild in Docker |
| `build_live_image.sh` | Build `vmlinuz-dhyve`, `initramfs-dhyve`, `alpine-base.xfs.img` |
| `build_test_layer.sh` | Build a per-test XFS image from a test-layer directory |
| `vmcall_exit.c` | Static binary installed at `/usr/local/bin/vmcall_exit`; issues `VMCALL_EXIT` hypercall |
| `test-layers/` | Per-test directories, each with an `init.sh` entrypoint |

## Building

### Prerequisites

- Docker (for `linux/amd64` container builds)

### Step 1: Build the kernel APK (slow, ~1-2 hours)

Only needed when the kernel version, determinism patch, or config changes.

```sh
./build_kernel.sh          # produces kernel/packages/x86_64/linux-dhyve-*.apk
```

### Step 2: Build the live image artifacts (fast, ~5 minutes)

Requires the kernel APK from step 1.

```sh
./build_live_image.sh      # produces vmlinuz-dhyve, initramfs-dhyve, alpine-base.xfs.img
```

### Step 3: Build a test layer

```sh
./build_test_layer.sh test-layers/hello-world hello-world.xfs.img
./build_test_layer.sh test-layers/randomness randomness.xfs.img
./build_test_layer.sh test-layers/tsc-zero-delta tsc-zero-delta.xfs.img
./build_test_layer.sh test-layers/race-file race-file.xfs.img
./build_test_layer.sh test-layers/process-net process-net.xfs.img
./build_test_layer.sh test-layers/netem-smoke netem-smoke.xfs.img
./build_test_layer.sh test-layers/busy-spin-starvation busy-spin-starvation.xfs.img
./build_test_layer.sh test-layers/timer-fence-mtrap timer-fence-mtrap.xfs.img
./build_test_layer.sh test-layers/nerdctl-compose-smoke nerdctl-compose-smoke.xfs.img
./build_test_layer.sh test-layers/nerdctl-compose-network nerdctl-compose-network.xfs.img
./build_test_layer.sh test-layers/chaos-probe chaos-probe.xfs.img
./build_test_layer.sh test-layers/raft-election raft-election.xfs.img
./build_test_layer.sh test-layers/valthree valthree.xfs.img
./build_test_layer.sh test-layers/dining-philosophers dining-philosophers.xfs.img
```

## Deploying

Use the artifact paths referenced by the `dhyve` repo's `.dhv.toml`, then push
and test from the `dhyve` repo with `dhv`.

```sh
# From the dhyve repo
dhv push
dhv test --auto-push
```

If you want to copy artifacts manually instead:

```sh
scp vmlinuz-dhyve initramfs-dhyve alpine-base.xfs.img test-layer.xfs.img peter@<host>:/usr/src/tools/dhyve/
```

## Determinism patches

- All kernel patches live in ../dhyve-guest/kernel/linux-dhyve/
- The kernel source version is 6.12.69 (both in ../linux-6.12/ and what the docker container uses)
- When creating patches, copy files to /tmp/, edit there, then diff against clean source
- Patches must be added to APKBUILD source= array and sha512sums with SKIP entries
- Do not edit files directly in git repos; use /tmp/ for patch preparation
