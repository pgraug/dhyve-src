#!/usr/bin/env python3
"""
gen-runc-config.py - Generate a minimal OCI runtime config.json for runc.

Reads the Docker image-config.json produced by 'docker inspect' to
inherit the image's default environment variables, then overrides
hostname, process args, and optional bind-mounts.
"""

import argparse
import json
import os
import sys


def main():
    parser = argparse.ArgumentParser(
        description="Generate runc config.json from Docker image metadata"
    )
    parser.add_argument(
        "--bundle", required=True,
        help="Path to bundle directory containing image-config.json"
    )
    parser.add_argument(
        "--hostname", required=True,
        help="Container hostname"
    )
    parser.add_argument(
        "--args", required=True,
        help="JSON array of process args (overrides image entrypoint+cmd)"
    )
    parser.add_argument(
        "--mount", action="append", default=[],
        help="Extra bind-mounts in the form src:dst"
    )
    parser.add_argument(
        "--hosts",
        help="Path to a host /etc/hosts file to bind-mount into the container"
    )
    parser.add_argument(
        "--out", required=True,
        help="Output config.json path"
    )
    opts = parser.parse_args()
    args = json.loads(opts.args)

    # Read image config produced by 'docker inspect --format={{json .Config}}'
    image_config_path = os.path.join(opts.bundle, "image-config.json")
    with open(image_config_path, "r") as f:
        image_config = json.load(f)

    # Inherit image environment variables (filter out empty ones)
    env = [e for e in (image_config.get("Env") or []) if e]

    # Default mounts every container needs
    mounts = [
        {"destination": "/proc", "type": "proc", "source": "proc"},
        {
            "destination": "/dev", "type": "tmpfs", "source": "tmpfs",
            "options": ["nosuid", "strictatime", "mode=755", "size=65536k"]
        },
        {
            "destination": "/dev/pts", "type": "devpts", "source": "devpts",
            "options": ["nosuid", "noexec", "newinstance",
                        "ptmxmode=0666", "mode=0620"]
        },
        {
            "destination": "/dev/shm", "type": "tmpfs", "source": "tmpfs",
            "options": ["nosuid", "noexec", "nodev",
                        "mode=1777", "size=65536k"]
        },
        {
            "destination": "/dev/mqueue", "type": "mqueue", "source": "mqueue",
            "options": ["nosuid", "noexec", "nodev"]
        },
        {
            "destination": "/sys", "type": "sysfs", "source": "sysfs",
            "options": ["nosuid", "noexec", "nodev", "ro"]
        },
        {
            "destination": "/tmp", "type": "tmpfs", "source": "tmpfs",
            "options": ["nosuid", "noexec", "nodev",
                        "mode=1777", "size=65536k"]
        },
        {
            "destination": "/run", "type": "tmpfs", "source": "tmpfs",
            "options": ["nosuid", "noexec", "nodev",
                        "mode=755", "size=65536k"]
        },
    ]

    # Bind-mount custom /etc/hosts if provided
    if opts.hosts:
        mounts.append({
            "destination": "/etc/hosts",
            "type": "bind",
            "source": opts.hosts,
            "options": ["rbind", "ro"]
        })

    # Add extra bind-mounts
    for m in opts.mount:
        parts = m.split(":")
        if len(parts) != 2:
            print(f"Invalid mount spec: {m}", file=sys.stderr)
            sys.exit(1)
        src, dst = parts
        mounts.append({
            "destination": dst,
            "type": "bind",
            "source": src,
            "options": ["rbind", "rw"]
        })

    spec = {
        "ociVersion": "1.0.2-dev",
        "process": {
            "terminal": False,
            "user": {"uid": 0, "gid": 0},
            "args": args,
            "env": env,
            "cwd": "/",
            "capabilities": {
                "bounding": [
                    "CAP_AUDIT_WRITE",
                    "CAP_KILL",
                    "CAP_NET_BIND_SERVICE",
                ],
                "effective": [
                    "CAP_AUDIT_WRITE",
                    "CAP_KILL",
                    "CAP_NET_BIND_SERVICE",
                ],
                "permitted": [
                    "CAP_AUDIT_WRITE",
                    "CAP_KILL",
                    "CAP_NET_BIND_SERVICE",
                ],
                "ambient": [
                    "CAP_AUDIT_WRITE",
                    "CAP_KILL",
                    "CAP_NET_BIND_SERVICE",
                ],
            },
            "rlimits": [
                {"type": "RLIMIT_NOFILE", "hard": 1024, "soft": 1024}
            ],
            "noNewPrivileges": True,
        },
        "root": {
            "path": "rootfs",
            "readonly": False,
        },
        "hostname": opts.hostname,
        "mounts": mounts,
        "linux": {
            "resources": {
                "devices": [{"allow": False, "access": "rwm"}]
            },
            "namespaces": [
                {"type": "pid"},
                {"type": "ipc"},
                {"type": "uts"},
                {"type": "mount"},
            ],
            "maskedPaths": [
                "/proc/kcore",
                "/proc/latency_stats",
                "/proc/timer_list",
                "/proc/timer_stats",
                "/proc/sched_debug",
                "/sys/firmware",
                "/proc/scsi",
            ],
            "readonlyPaths": [
                "/proc/asound",
                "/proc/bus",
                "/proc/fs",
                "/proc/irq",
                "/proc/sys",
                "/proc/sysrq-trigger",
            ],
        },
    }

    with open(opts.out, "w") as f:
        json.dump(spec, f, indent=2)
        f.write("\n")


if __name__ == "__main__":
    main()
