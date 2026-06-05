#!/bin/sh
#
# chaos-probe init.sh - Comprehensive non-determinism probing test layer
#
# Exercises as many kernel paths as possible. Each phase is logged so that
# when dhyve detects a branch-count divergence, the serial log tells us
# exactly which operation caused it.
#
# Design:
#   - Every phase/subphase is explicitly logged.
#   - Variable data (timestamps, PIDs, proc contents) is hashed by chaos_probe
#     so serial output itself is deterministic.
#   - Individual operations are wrapped so one unsupported syscall doesn't
#     kill the test.
#   - No wall-clock loops: fixed iteration counts only.
#

set -eu

PROBE=/test/chaos_probe
WORKDIR=/tmp/chaos-probe
LOG_DIR="$WORKDIR/logs"

die() {
	echo "chaos-probe: ERROR: $*"
	exec /usr/local/bin/vmcall_exit 1
}

mkdir -p "$LOG_DIR"

if [ ! -x "$PROBE" ]; then
	die "missing helper binary at $PROBE"
fi

echo "========================================"
echo "DHYVE TEST LAYER: chaos-probe"
echo "========================================"
echo "probe=$PROBE"
echo "workdir=$WORKDIR"
echo "log_dir=$LOG_DIR"

# ---------------------------------------------------------------------------
# phase=env
# ---------------------------------------------------------------------------
echo "phase=env"
echo "env.uid=$(id -u)"
echo "env.gid=$(id -g)"
echo "env.hostname=$(cat /proc/sys/kernel/hostname 2>/dev/null || echo unknown)"
echo "env.kernel=$(uname -r 2>/dev/null || echo unknown)"
echo "env.machine=$(uname -m 2>/dev/null || echo unknown)"

# ---------------------------------------------------------------------------
# phase=entropy
# ---------------------------------------------------------------------------
echo "phase=entropy"
echo "subphase=getrandom"
"$PROBE" entropy getrandom || echo "subphase=getrandom rc=$?"
echo "subphase=getentropy"
"$PROBE" entropy getentropy || echo "subphase=getentropy rc=$?"
echo "subphase=urandom"
"$PROBE" entropy urandom || echo "subphase=urandom rc=$?"
echo "subphase=random-nb"
"$PROBE" entropy random-nb || echo "subphase=random-nb rc=$?"
echo "subphase=grnd-nonblock"
"$PROBE" entropy grnd-nonblock || echo "subphase=grnd-nonblock rc=$?"
echo "subphase=grnd-random-nb"
"$PROBE" entropy grnd-random-nb || echo "subphase=grnd-random-nb rc=$?"

# ---------------------------------------------------------------------------
# phase=timers
# ---------------------------------------------------------------------------
echo "phase=timers"
"$PROBE" timers || echo "phase=timers rc=$?"

# ---------------------------------------------------------------------------
# phase=memory
# ---------------------------------------------------------------------------
echo "phase=memory"
echo "subphase=mmap-anon"
"$PROBE" memory mmap-anon 64 4 || echo "subphase=mmap-anon rc=$?"
echo "subphase=mmap-file"
"$PROBE" memory mmap-file 32 4 || echo "subphase=mmap-file rc=$?"
echo "subphase=mincore"
"$PROBE" memory mincore 64 || echo "subphase=mincore rc=$?"
echo "subphase=madvise"
"$PROBE" memory madvise 64 || echo "subphase=madvise rc=$?"
echo "subphase=mlock"
"$PROBE" memory mlock 16 || echo "subphase=mlock rc=$?"
echo "subphase=mprotect"
"$PROBE" memory mprotect 64 || echo "subphase=mprotect rc=$?"

# ---------------------------------------------------------------------------
# phase=proc
# ---------------------------------------------------------------------------
echo "phase=proc"
for f in cpuinfo meminfo stat interrupts softirqs vmstat diskstats loadavg uptime version; do
	echo "subphase=proc-$f"
	"$PROBE" proc "/proc/$f" || echo "subphase=proc-$f rc=$?"
done
echo "subphase=proc-self-status"
"$PROBE" proc /proc/self/status || echo "subphase=proc-self-status rc=$?"
echo "subphase=proc-self-smaps"
"$PROBE" proc /proc/self/smaps || echo "subphase=proc-self-smaps rc=$?"
echo "subphase=proc-self-maps"
"$PROBE" proc /proc/self/maps || echo "subphase=proc-self-maps rc=$?"
echo "subphase=proc-self-stat"
"$PROBE" proc /proc/self/stat || echo "subphase=proc-self-stat rc=$?"
echo "subphase=proc-self-statm"
"$PROBE" proc /proc/self/statm || echo "subphase=proc-self-statm rc=$?"
echo "subphase=proc-self-fd"
"$PROBE" proc /proc/self/fd || echo "subphase=proc-self-fd rc=$?"
echo "subphase=proc-self-task"
"$PROBE" proc /proc/self/task || echo "subphase=proc-self-task rc=$?"
echo "subphase=proc-sys-kernel-random-entropy-avail"
"$PROBE" proc /proc/sys/kernel/random/entropy_avail || echo "subphase=proc-sys-kernel-random-entropy-avail rc=$?"
echo "subphase=proc-sys-kernel-random-poolsize"
"$PROBE" proc /proc/sys/kernel/random/poolsize || echo "subphase=proc-sys-kernel-random-poolsize rc=$?"

# ---------------------------------------------------------------------------
# phase=sysfs
# ---------------------------------------------------------------------------
echo "phase=sysfs"
for p in \
	/devices/system/cpu \
	/kernel/debug \
	/devices/system/clocksource \
	/devices/system/machinecheck; do
	echo "subphase=sysfs-$p"
	"$PROBE" sysfs "$p" || echo "subphase=sysfs-$p rc=$?"
done

# ---------------------------------------------------------------------------
# phase=sched
# ---------------------------------------------------------------------------
echo "phase=sched"
echo "subphase=nice"
"$PROBE" sched nice || echo "subphase=nice rc=$?"
echo "subphase=affinity"
"$PROBE" sched affinity || echo "subphase=affinity rc=$?"
echo "subphase=yield-loop"
"$PROBE" sched yield-loop 1000 || echo "subphase=yield-loop rc=$?"

# ---------------------------------------------------------------------------
# phase=signals
# ---------------------------------------------------------------------------
echo "phase=signals"
echo "subphase=raise"
"$PROBE" signals raise || echo "subphase=raise rc=$?"
echo "subphase=sigtimedwait"
"$PROBE" signals sigtimedwait || echo "subphase=sigtimedwait rc=$?"
echo "subphase=signalfd"
"$PROBE" signals signalfd || echo "subphase=signalfd rc=$?"
echo "subphase=alarm"
"$PROBE" signals alarm || echo "subphase=alarm rc=$?"

# ---------------------------------------------------------------------------
# phase=pollables
# ---------------------------------------------------------------------------
echo "phase=pollables"
echo "subphase=eventfd"
"$PROBE" pollables eventfd || echo "subphase=eventfd rc=$?"
echo "subphase=timerfd"
"$PROBE" pollables timerfd || echo "subphase=timerfd rc=$?"
echo "subphase=pipe-splice"
"$PROBE" pollables pipe-splice || echo "subphase=pipe-splice rc=$?"
echo "subphase=epoll"
"$PROBE" pollables epoll || echo "subphase=epoll rc=$?"

# ---------------------------------------------------------------------------
# phase=sockets
# ---------------------------------------------------------------------------
echo "phase=sockets"
echo "subphase=unix-stream"
"$PROBE" sockets unix-stream || echo "subphase=unix-stream rc=$?"
echo "subphase=unix-dgram"
"$PROBE" sockets unix-dgram || echo "subphase=unix-dgram rc=$?"
echo "subphase=inet-loopback-prep"
ip link set lo up 2>/dev/null || ifconfig lo up 2>/dev/null || true
ip addr add 127.0.0.1/8 dev lo 2>/dev/null || true
echo "subphase=inet-loopback"
"$PROBE" sockets inet-loopback || echo "subphase=inet-loopback rc=$?"

# ---------------------------------------------------------------------------
# phase=namespaces
# ---------------------------------------------------------------------------
echo "phase=namespaces"
echo "subphase=read-ns"
"$PROBE" namespaces read-ns || echo "subphase=read-ns rc=$?"
echo "subphase=unshare-net"
"$PROBE" namespaces unshare-net || echo "subphase=unshare-net rc=$?"
echo "subphase=unshare-mnt"
"$PROBE" namespaces unshare-mnt || echo "subphase=unshare-mnt rc=$?"
echo "subphase=unshare-pid"
"$PROBE" namespaces unshare-pid || echo "subphase=unshare-pid rc=$?"
echo "subphase=unshare-user"
"$PROBE" namespaces unshare-user || echo "subphase=unshare-user rc=$?"

# ---------------------------------------------------------------------------
# phase=cgroups
# ---------------------------------------------------------------------------
echo "phase=cgroups"
echo "subphase=read-hierarchy"
"$PROBE" cgroups read-hierarchy || echo "subphase=read-hierarchy rc=$?"
echo "subphase=write-cpu-max"
"$PROBE" cgroups write-cpu-max || echo "subphase=write-cpu-max rc=$?"
echo "subphase=write-memory-max"
"$PROBE" cgroups write-memory-max || echo "subphase=write-memory-max rc=$?"

# ---------------------------------------------------------------------------
# phase=cpuid
# ---------------------------------------------------------------------------
echo "phase=cpuid"
"$PROBE" cpuid || echo "phase=cpuid rc=$?"

# ---------------------------------------------------------------------------
# phase=syscalls
# ---------------------------------------------------------------------------
echo "phase=syscalls"
echo "subphase=prctl"
"$PROBE" syscalls prctl || echo "subphase=prctl rc=$?"
echo "subphase=arch_prctl"
"$PROBE" syscalls arch_prctl || echo "subphase=arch_prctl rc=$?"
echo "subphase=uname"
"$PROBE" syscalls uname || echo "subphase=uname rc=$?"
echo "subphase=sysinfo"
"$PROBE" syscalls sysinfo || echo "subphase=sysinfo rc=$?"
echo "subphase=getcpu"
"$PROBE" syscalls getcpu || echo "subphase=getcpu rc=$?"
echo "subphase=capget"
"$PROBE" syscalls capget || echo "subphase=capget rc=$?"
echo "subphase=getuid"
"$PROBE" syscalls getuid || echo "subphase=getuid rc=$?"
echo "subphase=getpid"
"$PROBE" syscalls getpid || echo "subphase=getpid rc=$?"

# ---------------------------------------------------------------------------
# phase=thread-stress
# ---------------------------------------------------------------------------
echo "phase=thread-stress"
"$PROBE" thread-stress 8 1000 || echo "phase=thread-stress rc=$?"

# ---------------------------------------------------------------------------
# phase=fork-stress
# ---------------------------------------------------------------------------
echo "phase=fork-stress"
"$PROBE" fork-stress 16 || echo "phase=fork-stress rc=$?"

# ---------------------------------------------------------------------------
# phase=concurrent-proc-read
# ---------------------------------------------------------------------------
echo "phase=concurrent-proc-read"
"$PROBE" concurrent-proc-read || echo "phase=concurrent-proc-read rc=$?"

# ---------------------------------------------------------------------------
# phase=execve-stress
# ---------------------------------------------------------------------------
echo "phase=execve-stress"
"$PROBE" execve-stress 32 || echo "phase=execve-stress rc=$?"

# ---------------------------------------------------------------------------
# phase=seccomp-load
# ---------------------------------------------------------------------------
echo "phase=seccomp-load"
"$PROBE" seccomp-load || echo "phase=seccomp-load rc=$?"

# ---------------------------------------------------------------------------
# phase=clone-all-ns
# ---------------------------------------------------------------------------
echo "phase=clone-all-ns"
"$PROBE" clone-all-ns || echo "phase=clone-all-ns rc=$?"

# ---------------------------------------------------------------------------
# phase=posix-timer
# ---------------------------------------------------------------------------
echo "phase=posix-timer"
"$PROBE" posix-timer || echo "phase=posix-timer rc=$?"

# ---------------------------------------------------------------------------
# phase=unix-server
# ---------------------------------------------------------------------------
echo "phase=unix-server"
"$PROBE" unix-server || echo "phase=unix-server rc=$?"

# ---------------------------------------------------------------------------
# phase=inotify-watch
# ---------------------------------------------------------------------------
echo "phase=inotify-watch"
"$PROBE" inotify-watch || echo "phase=inotify-watch rc=$?"

# ---------------------------------------------------------------------------
# phase=posix-ipc
# ---------------------------------------------------------------------------
echo "phase=posix-ipc"
"$PROBE" posix-ipc || echo "phase=posix-ipc rc=$?"

# ---------------------------------------------------------------------------
# phase=fcntl-locks
# ---------------------------------------------------------------------------
echo "phase=fcntl-locks"
"$PROBE" fcntl-locks || echo "phase=fcntl-locks rc=$?"

# ---------------------------------------------------------------------------
# phase=mremap-pages
# ---------------------------------------------------------------------------
echo "phase=mremap-pages"
"$PROBE" mremap-pages || echo "phase=mremap-pages rc=$?"

# ---------------------------------------------------------------------------
# phase=brk-heap
# ---------------------------------------------------------------------------
echo "phase=brk-heap"
"$PROBE" brk-heap || echo "phase=brk-heap rc=$?"

# ---------------------------------------------------------------------------
# phase=getdents-proc
# ---------------------------------------------------------------------------
echo "phase=getdents-proc"
"$PROBE" getdents-proc || echo "phase=getdents-proc rc=$?"

# ---------------------------------------------------------------------------
# phase=perf-io-uring
# ---------------------------------------------------------------------------
echo "phase=perf-io-uring"
"$PROBE" perf-io-uring || echo "phase=perf-io-uring rc=$?"

# ---------------------------------------------------------------------------
# phase=signal-storm
# ---------------------------------------------------------------------------
echo "phase=signal-storm"
"$PROBE" signal-storm || echo "phase=signal-storm rc=$?"

# ---------------------------------------------------------------------------
# phase=epoll-storm
# ---------------------------------------------------------------------------
echo "phase=epoll-storm"
"$PROBE" epoll-storm || echo "phase=epoll-storm rc=$?"

# ---------------------------------------------------------------------------
# phase=socket-wakeup
# ---------------------------------------------------------------------------
echo "phase=socket-wakeup"
"$PROBE" socket-wakeup || echo "phase=socket-wakeup rc=$?"

# ---------------------------------------------------------------------------
# phase=sigurg-storm
# ---------------------------------------------------------------------------
echo "phase=sigurg-storm"
"$PROBE" sigurg-storm || echo "phase=sigurg-storm rc=$?"

# ---------------------------------------------------------------------------
# phase=timer-create-destroy
# ---------------------------------------------------------------------------
echo "phase=timer-create-destroy"
"$PROBE" timer-create-destroy || echo "phase=timer-create-destroy rc=$?"

# ---------------------------------------------------------------------------
# phase=proc-race
# ---------------------------------------------------------------------------
echo "phase=proc-race"
"$PROBE" proc-race || echo "phase=proc-race rc=$?"

# ---------------------------------------------------------------------------
# phase=file-race
# ---------------------------------------------------------------------------
echo "phase=file-race"
"$PROBE" file-race || echo "phase=file-race rc=$?"

# ---------------------------------------------------------------------------
# phase=mmap-stress
# ---------------------------------------------------------------------------
echo "phase=mmap-stress"
"$PROBE" mmap-stress || echo "phase=mmap-stress rc=$?"

# ---------------------------------------------------------------------------
# phase=mount-stress
# ---------------------------------------------------------------------------
echo "phase=mount-stress"
"$PROBE" mount-stress || echo "phase=mount-stress rc=$?"

# ---------------------------------------------------------------------------
# phase=clone-exec
# ---------------------------------------------------------------------------
echo "phase=clone-exec"
"$PROBE" clone-exec || echo "phase=clone-exec rc=$?"

# ---------------------------------------------------------------------------
# phase=cgroup-procs
# ---------------------------------------------------------------------------
echo "phase=cgroup-procs"
"$PROBE" cgroup-procs || echo "phase=cgroup-procs rc=$?"

# ---------------------------------------------------------------------------
# phase=fd-table
# ---------------------------------------------------------------------------
echo "phase=fd-table"
"$PROBE" fd-table || echo "phase=fd-table rc=$?"

# ---------------------------------------------------------------------------
# phase=pipe-flood
# ---------------------------------------------------------------------------
echo "phase=pipe-flood"
"$PROBE" pipe-flood || echo "phase=pipe-flood rc=$?"

# ---------------------------------------------------------------------------
# phase=unix-dgram-flood
# ---------------------------------------------------------------------------
echo "phase=unix-dgram-flood"
"$PROBE" unix-dgram-flood || echo "phase=unix-dgram-flood rc=$?"

# ---------------------------------------------------------------------------
# phase=signal-pending
# ---------------------------------------------------------------------------
echo "phase=signal-pending"
"$PROBE" signal-pending || echo "phase=signal-pending rc=$?"

# ---------------------------------------------------------------------------
# phase=fork-bomb-light
# ---------------------------------------------------------------------------
echo "phase=fork-bomb-light"
"$PROBE" fork-bomb-light || echo "phase=fork-bomb-light rc=$?"

# ---------------------------------------------------------------------------
# phase=ptrace-peek
# ---------------------------------------------------------------------------
echo "phase=ptrace-peek"
"$PROBE" ptrace-peek || echo "phase=ptrace-peek rc=$?"

# ---------------------------------------------------------------------------
# phase=landlock-rules
# ---------------------------------------------------------------------------
echo "phase=landlock-rules"
"$PROBE" landlock-rules || echo "phase=landlock-rules rc=$?"

# ---------------------------------------------------------------------------
# phase=userfaultfd
# ---------------------------------------------------------------------------
echo "phase=userfaultfd"
"$PROBE" userfaultfd || echo "phase=userfaultfd rc=$?"

# ---------------------------------------------------------------------------
# phase=process-vm
# ---------------------------------------------------------------------------
echo "phase=process-vm"
"$PROBE" process-vm || echo "phase=process-vm rc=$?"

# ---------------------------------------------------------------------------
# phase=futex-storm
# ---------------------------------------------------------------------------
echo "phase=futex-storm"
"$PROBE" futex-storm || echo "phase=futex-storm rc=$?"

# ---------------------------------------------------------------------------
# phase=rtnetlink
# ---------------------------------------------------------------------------
echo "phase=rtnetlink"
"$PROBE" rtnetlink || echo "phase=rtnetlink rc=$?"

# ---------------------------------------------------------------------------
# phase=fanotify-watch
# ---------------------------------------------------------------------------
echo "phase=fanotify-watch"
"$PROBE" fanotify-watch || echo "phase=fanotify-watch rc=$?"

# ---------------------------------------------------------------------------
# phase=open-path
# ---------------------------------------------------------------------------
echo "phase=open-path"
"$PROBE" open-path || echo "phase=open-path rc=$?"

# ---------------------------------------------------------------------------
# phase=statx-call
# ---------------------------------------------------------------------------
echo "phase=statx-call"
"$PROBE" statx-call || echo "phase=statx-call rc=$?"

# ---------------------------------------------------------------------------
# phase=sched-rt
# ---------------------------------------------------------------------------
echo "phase=sched-rt"
"$PROBE" sched-rt || echo "phase=sched-rt rc=$?"

# ---------------------------------------------------------------------------
# phase=final-hash
# ---------------------------------------------------------------------------
echo "phase=final-hash"
"$PROBE" final-hash || echo "phase=final-hash rc=$?"

# ---------------------------------------------------------------------------
# phase=exit
# ---------------------------------------------------------------------------
echo "chaos-probe: success"
echo "========================================"

exec /usr/local/bin/vmcall_exit 0
