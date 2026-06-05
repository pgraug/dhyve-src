# dhv — The dhyve CLI

CLI toolchain for developing and testing dhyve, a deterministic hypervisor based on FreeBSD's bhyve. Pushes
local source changes to a bare-metal FreeBSD test server and runs serialized
tests through a queue daemon that owns the full kernel module lifecycle.

## Components

- **`dhv`** — developer-facing CLI, runs on macOS, Linux, and FreeBSD
- **`dhvd`** — queue daemon, runs as root on the FreeBSD test server

## Requirements

**Development machine:**
- Rust toolchain
- `rsync`
- SSH access to the test server (with key-based auth)

**Test server:**
- FreeBSD (bare-metal)
- `dhvd` running as root

## Installation

```bash
cargo build --release
```

Copy `dhv` to your `$PATH` on your development machine. Copy `dhvd` to the
FreeBSD test server and run it as root (e.g. via an rc.d service).

## Configuration

Add a `.dhv.toml` to your project root:

```toml
[server]
host = "freebsd-box.example.com"
user = "dhv"
base_path = "/home/dhv/workspaces"
socket = "/run/dhvd.sock"

[workspace]
# defaults to $USER if unset
name = "peter"

[build]
module = "vmm.ko"
binary = "bhyve"

[test]
runs = 3
max_branches = "500M" # Max conditional branch count to run tests until.
timeout = 60 # seconds per test run if max_branches is not hit first.

[artifacts]
vmlinuz = "../dhyve-guest/vmlinuz-dhyve"
system_map = "../dhyve-guest/System.map-dhyve"
initramfs = "../dhyve-guest/initramfs-dhyve"
base_image = "../dhyve-guest/alpine-base.xfs.img"
test_image = "../dhyve-guest/test-layer.xfs.img"
remote_dir = "images"
```

`system_map` and `vmlinuz` are used for RIP translation and should match the
current guest build.

In Alpine mode, `dhvd` passes `base_image` and `test_image` to `bhyve` as
`pmem.base_image=` and `pmem.test_image=`. Inside the guest they appear as
`/dev/pmem0` and `/dev/pmem1`.

## Usage

```bash
# Push local changes to your server workspace. You can't push to a workspace that has tests running or queued.
dhv push

# Run tests (pushes first, then runs via dhvd queue).
dhv test
dhv test --runs <num>
dhv test --fail-fast-on-divergence
dhv test --max-branches <count>
dhv test --seed <decimal-or-0xhex>
dhv test --auto-push

# If --seed is omitted, dhv uses deterministic seed 0.
# If --fail-fast-on-divergence is set, dhvd stops the remaining runs as soon as
# any completed pair differs in exact normalized logs or final regs/mem hashes.

# Queue management
dhv queue        # show current queue and who is running
dhv cancel       # remove yourself from the queue and stop your tests if they're running. Asks for confirmation.
dhv cancel <test-id> # admin command to cancel a specific test job by ID not limited to your own. Asks for confirmation.   

# Inspect results
dhv <test-id>                 # default report for a finished test
dhv <test-id> report          # explicit report form
dhv <test-id> logs 1          # normalized log for run 1
dhv <test-id> logs 1 --start 200 --end 240
dhv <test-id> logs 1 2        # smart diff between two runs
dhv <test-id> logs 1 2 --raw  # raw diff instead of normalized view
dhv <test-id> logs 1 2 --start 140 --end 146
dhv <test-id> logs 1 --grep 'VMEXIT'
dhv <test-id> logs 1 2 --grep 'rip=' -- -i -A2
dhv <test-id> types 1         # type/vmexit counts for one run
dhv <test-id> types 1 2       # side-by-side count deltas
dhv <test-id> mem 1           # final-fence RAM/register hashes for one run
dhv <test-id> mem 1 2         # compare final-fence RAM/register hashes
dhv <test-id> groups          # explain exact vs shape-equivalent clustering
dhv rip 0xffffffff81000010    # translate one or more guest RIPs
dhv rip <test-id>             # annotate RIP-bearing lines across all runs
dhv rip <test-id> 1           # annotate one run

# Reports show both exact groups and shape groups.
# Shape groups cluster runs that only differ by numeric drift or short insertions.
# Exact group mismatch is still a test failure; shape groups are for diagnosis only.
# `dhv <test-id> logs` defaults to a focused window unless you pass `--start` / `--end`.
# `dhv <test-id> logs --grep <pattern>` passes grep flags after `--` and defaults to `-m 100`.

# Workspace management
dhv status       # show all running bhyve processes, /dev/vmm/* devices, and
                 # tap interfaces on the server, and which workspace's vmm.ko
                 # is currently loaded
dhv clean        # trigger a full cleanup sweep on the server (kills stray
                 # bhyve processes, destroys VM devices, tears down tap
                 # interfaces, unloads vmm.ko). only permitted when no test
                 # job is running. affects the whole machine — use with care.
```

When run on a non-FreeBSD machine, commands are transparently relayed over SSH
and output is streamed back to your terminal.

## Multi-Developer Workflow

Each developer has an isolated workspace directory on the server. `dhv push`
and `dhv build` are non-exclusive and can run in parallel. `dhv test` is
serialized through `dhvd` — if someone is already running tests, you are
queued and notified of your position. Use `dhv queue` to see the current
status.

`dhvd` enforces a full cleanup sweep before every test run regardless of how
the previous run ended:

1. Kill stray `bhyve` processes
2. Destroy all `/dev/vmm/*` devices
3. Tear down all `tap` interfaces
4. Unload and reload your workspace's `vmm.ko` (checksum verified)

This guarantees a clean slate for every run.

## Determinism Notes

- `dhvd` runs each test job with an explicit minimal environment (`env_clear`)
  to prevent shell profile contamination
- The checksum of the loaded `vmm.ko` is recorded in each run's metadata
- Run `ntpd` in slew-only mode on the server to avoid clock steps during tests
- Avoid running `dhv push` while tests are in progress as I/O contention may
  skew timing-sensitive results

## Project Structure

```text
dhv/
├── crates/
│   ├── dhv/          # client CLI
│   ├── dhvd/         # server daemon
│   └── dhv-common/   # shared types (IPC protocol, config)
└── .dhv.toml
```
