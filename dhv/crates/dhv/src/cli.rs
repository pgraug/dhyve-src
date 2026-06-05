use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "dhv",
    about = "CLI for developing and testing dhyve",
    after_help = concat!(
        "Test result inspection:\n",
        "  dhv <test-id>                 default report\n",
        "  dhv <test-id> report          summary report\n",
        "  dhv <test-id> logs ...        inspect one run or diff two runs\n",
        "  dhv <test-id> uart ...        print deterministic UART TX lines\n",
        "  dhv <test-id> types ...       compare normalized or raw event counts\n",
        "  dhv <test-id> mem ...         inspect final state hashes, regs, and RAM\n",
        "  dhv <test-id> groups          show exact and shape-equivalent groups\n",
        "\n",
        "Run `dhv <command> --help` or `dhv <test-id> <subcommand> --help` for command-specific options."
    ),
    version
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Push local changes to your server workspace.
    ///
    /// Blocked if the workspace has tests queued or running.
    Push {
        /// Only check whether a push is allowed (no rsync). Used internally
        /// when the client relays the lock check over SSH before rsyncing.
        #[arg(long, hide = true)]
        check_only: bool,
    },

    /// Run determinism tests (optionally push first).
    Test(TestArgs),

    /// Show the current test queue.
    Queue,

    /// Cancel a queued or running job (asks for confirmation).
    Cancel {
        /// Test ID to cancel. Omit to cancel your own job.
        test_id: Option<String>,
    },

    /// Show running bhyve processes, /dev/vmm/* devices, tap interfaces and
    /// which workspace's vmm.ko is currently loaded.
    Status,

    /// Build libvmmapi, vmm.ko, and bhyve in the server workspace.
    Build,

    /// Start, reuse, stop, or execute commands in a debug VM session.
    Debug(DebugArgs),

    /// Control the API-first director subsystem.
    Director(DirectorArgs),

    /// Translate guest RIP addresses to symbols and disassembly.
    Rip {
        #[arg(allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Trigger a full cleanup sweep on the server.
    ///
    /// Kills stray bhyve processes, destroys VM devices, tears down tap
    /// interfaces, and unloads vmm.ko.  Rejected if a test job is running.
    Clean {
        /// Skip the confirmation prompt.
        #[arg(short = 'y', long)]
        yes: bool,
    },

    /// Show dhv version information.
    Version(VersionArgs),
}

#[derive(Debug, clap::Args)]
pub struct DebugArgs {
    /// Stop the current debug session for this workspace.
    #[arg(long)]
    pub stop: bool,

    /// Command to execute inside the persistent debug VM.
    #[arg(last = true, trailing_var_arg = true)]
    pub command: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub struct DirectorArgs {
    #[command(subcommand)]
    pub command: DirectorCommand,
}

#[derive(Debug, clap::Args)]
pub struct DirectorArtifactArgs {
    #[command(subcommand)]
    pub command: DirectorArtifactCommand,
}

#[derive(Debug, clap::Args)]
pub struct DirectorSnapshotArgs {
    #[command(subcommand)]
    pub command: DirectorSnapshotCommand,
}

#[derive(Debug, clap::Args)]
pub struct DirectorNodeArgs {
    #[command(subcommand)]
    pub command: DirectorNodeCommand,
}

#[derive(Debug, Subcommand)]
pub enum DirectorCommand {
    /// Build a local director test-layer image.
    Build(DirectorBuildArgs),

    /// Inspect uploaded artifact bundles.
    Artifact(DirectorArtifactArgs),

    /// Create and inspect director snapshots.
    Snapshot(DirectorSnapshotArgs),

    /// Inspect execution tree nodes.
    Node(DirectorNodeArgs),

    /// Fork a child session from a paused execution node.
    Fork(DirectorForkArgs),

    /// Queue a one-shot resume plan for the next Ready stop.
    PlanResumeAtReady {
        /// Arm an exact branch-count fence when the queued plan resumes.
        #[arg(long)]
        target_branch_count: Option<String>,

        /// Ignore stop probes until this probe id is reached.
        #[arg(long)]
        target_probe_id: Option<u64>,

        /// Session ID to queue the plan for.
        session_id: String,
    },

    /// Create a director session from an artifact or snapshot.
    Create(DirectorCreateArgs),

    /// List known director sessions.
    List {
        /// Include destroyed session tombstones.
        #[arg(long)]
        include_destroyed: bool,
    },

    /// List child sessions of one execution node.
    Children {
        /// Parent execution node ID.
        parent_execution_node_id: String,
    },

    /// Inspect execution tree ancestry and branch points.
    Tree(DirectorTreeArgs),

    /// Inspect the persisted replay path for one execution point.
    Replay(DirectorReplayArgs),

    /// Show one director session.
    Show {
        /// Include destroyed session tombstones.
        #[arg(long)]
        include_destroyed: bool,

        /// Session ID to inspect.
        session_id: String,
    },

    /// Update policy fields on one director session.
    SetPolicy {
        /// Session ID to update.
        session_id: String,

        /// Update the session snapshot policy.
        #[arg(long, value_enum)]
        snapshot_policy: Option<DirectorSnapshotPolicyArg>,

        /// Pause when the session reaches a future ready stop.
        #[arg(long, conflicts_with = "no_pause_on_ready")]
        pause_on_ready: bool,

        /// Continue automatically at future ready stops.
        #[arg(long, conflicts_with = "pause_on_ready")]
        no_pause_on_ready: bool,
    },

    /// Mark a session as started.
    Start {
        /// Session ID to start.
        session_id: String,
    },

    /// Pause a running session.
    Pause {
        /// Session ID to pause.
        session_id: String,
    },

    /// Resume a paused session.
    Resume {
        /// Reject the resume if the session is no longer paused at this stop sequence.
        #[arg(long)]
        expected_stop_seq: Option<u64>,

        /// Arm an exact branch-count fence before resuming.
        #[arg(long)]
        target_branch_count: Option<String>,

        /// Ignore stop probes until this probe id is reached.
        #[arg(long)]
        target_probe_id: Option<u64>,

        /// Session ID to resume.
        session_id: String,
    },

    /// Destroy a session.
    Destroy {
        /// Session ID to destroy.
        session_id: String,
    },

    /// Stream lifecycle events.
    Events {
        /// Filter to one session.
        session_id: Option<String>,

        /// Start streaming at or after this event sequence.
        #[arg(long)]
        from_seq: Option<u64>,
    },

    /// Show persisted lifecycle and stop history.
    History {
        /// Filter to one session.
        session_id: Option<String>,

        /// Include events at or after this sequence.
        #[arg(long)]
        from_seq: Option<u64>,

        /// Maximum number of events to return.
        #[arg(long)]
        limit: Option<usize>,
    },

    /// Read guest CPU registers from a paused session.
    Registers {
        /// Session ID to inspect.
        session_id: String,

        /// vCPU to read registers from.
        #[arg(long, default_value_t = 0)]
        vcpu_id: u32,
    },

    /// Read bhyve stdout and stderr logs for a session.
    Logs {
        /// Session ID to inspect.
        session_id: String,

        /// Number of trailing lines to return.
        #[arg(long)]
        tail: Option<usize>,
    },

    /// Read guest memory at a guest physical address.
    Read {
        /// Session ID to inspect.
        session_id: String,

        /// Guest physical address to read from (hex or decimal).
        gpa: String,

        /// Number of bytes to read.
        #[arg(long, default_value = "64")]
        len: usize,
    },

    /// Write guest memory at a guest physical address.
    Write {
        /// Session ID to write to.
        session_id: String,

        /// Guest physical address to write to (hex or decimal).
        gpa: String,

        /// Hex data to write (e.g. `deadbeef`).
        #[arg(long)]
        data: String,
    },

    /// Set guest register(s) on a paused session.
    SetRegister {
        /// Session ID to modify.
        session_id: String,

        /// Register name (e.g. `rip`, `rax`, `rsp`).
        #[arg(long)]
        name: String,

        /// Register value (hex or decimal).
        #[arg(long)]
        value: String,
    },

    /// Set log-triggered stop and heuristic ready patterns.
    SetLogPatterns {
        /// Session ID to modify.
        session_id: String,

        /// Substring pattern that triggers a stop when seen in guest stdout.
        #[arg(long)]
        log_stop_pattern: Option<String>,

        /// Substring pattern that triggers heuristic ready when seen in guest stdout.
        #[arg(long)]
        heuristic_ready_pattern: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum DirectorArtifactCommand {
    /// List known artifact bundles.
    List {
        /// Filter to one workspace.
        #[arg(long)]
        workspace: Option<String>,
    },

    /// Show one artifact bundle.
    Show {
        /// Artifact ID to inspect.
        artifact_id: String,
    },

    /// Upload configured bundle files and register them as a named artifact.
    Upload {
        /// Artifact name within the current workspace.
        artifact_name: String,

        /// Override the configured test-layer image for this upload only.
        #[arg(long)]
        test_image: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum DirectorSnapshotCommand {
    /// Create a snapshot from a paused director session.
    Create {
        /// Session ID to snapshot.
        session_id: String,

        /// Optional snapshot name.
        #[arg(long)]
        name: Option<String>,
    },

    /// List known snapshots.
    List {
        /// Filter to one session.
        #[arg(long)]
        session_id: Option<String>,
    },

    /// Show one snapshot.
    Show {
        /// Snapshot ID to inspect.
        snapshot_id: String,
    },

    /// Delete one snapshot.
    Delete {
        /// Snapshot ID to delete.
        snapshot_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum DirectorNodeCommand {
    /// List known execution nodes.
    List {
        /// Filter to one session.
        #[arg(long)]
        session_id: Option<String>,

        /// Filter to children of one parent execution node.
        #[arg(long)]
        parent_execution_node_id: Option<String>,
    },

    /// Show one execution node.
    Show {
        /// Execution node ID to inspect.
        execution_node_id: String,
    },
}

#[derive(Debug, clap::Args)]
pub struct DirectorBuildArgs {
    /// Source directory containing init.sh and optional prepare.sh.
    pub source_dir: Option<String>,

    /// Output image path.
    #[arg(long)]
    pub output: Option<String>,

    /// Compose file to package into the generic director-compose layer.
    #[arg(long, conflicts_with = "source_dir")]
    pub compose: Option<String>,

    /// Guest-visible readiness marker path for the generic director-compose layer.
    #[arg(long, requires = "compose")]
    pub ready_path: Option<String>,

    /// OCI image tarball to import inside the guest. Repeat for multiple images.
    #[arg(long, requires = "compose")]
    pub image_tar: Vec<String>,

    /// Optional CNI network config file for the generic director-compose layer.
    #[arg(long, requires = "compose")]
    pub network_config: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct DirectorForkArgs {
    /// Parent session to fork from.
    #[arg(conflicts_with_all = ["execution_node_id", "snapshot_id", "snapshot_name"])]
    pub session_id: Option<String>,

    /// Fork directly from an execution node.
    #[arg(long, conflicts_with_all = ["snapshot_id", "snapshot_name"])]
    pub execution_node_id: Option<String>,

    /// Fork directly from a snapshot.
    #[arg(long, conflicts_with = "snapshot_name")]
    pub snapshot_id: Option<String>,

    /// Fork from the most recent snapshot with this name.
    #[arg(long)]
    pub snapshot_name: Option<String>,

    /// Snapshot policy for the child session.
    #[arg(long, value_enum, default_value_t = DirectorSnapshotPolicyArg::ManualOnly)]
    pub snapshot_policy: DirectorSnapshotPolicyArg,

    /// Resume immediately after ready instead of pausing.
    #[arg(long)]
    pub no_pause_on_ready: bool,
}

#[derive(Debug, clap::Args)]
pub struct DirectorCreateArgs {
    /// Create from this artifact ID.
    #[arg(long, conflicts_with = "snapshot_id")]
    pub artifact_id: Option<String>,

    /// Create from this snapshot ID.
    #[arg(long, conflicts_with = "artifact_id")]
    pub snapshot_id: Option<String>,

    /// Snapshot policy for the new session.
    #[arg(long, value_enum, default_value = "manual-only")]
    pub snapshot_policy: DirectorSnapshotPolicyArg,

    /// Continue automatically at ready instead of pausing.
    #[arg(long, default_value_t = false)]
    pub no_pause_on_ready: bool,
}

#[derive(Debug, clap::Args)]
pub struct DirectorTreeArgs {
    /// Start from this session's current execution node.
    #[arg(conflicts_with = "execution_node_id")]
    pub session_id: Option<String>,

    /// Start from this execution node directly.
    #[arg(long)]
    pub execution_node_id: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct DirectorReplayArgs {
    /// Inspect replay path for this session.
    #[arg(conflicts_with_all = ["execution_node_id", "snapshot_id"])]
    pub session_id: Option<String>,

    /// Inspect replay path for this execution node.
    #[arg(long, conflicts_with = "snapshot_id")]
    pub execution_node_id: Option<String>,

    /// Inspect replay path for this snapshot.
    #[arg(long)]
    pub snapshot_id: Option<String>,
}

#[derive(Clone, Debug, clap::ValueEnum)]
pub enum DirectorSnapshotPolicyArg {
    ManualOnly,
    OnNamedState,
    BeforeFirstFork,
    OnEviction,
}

#[derive(Debug, clap::Args)]
pub struct VersionArgs {
    /// Also print the daemon version from the FreeBSD server.
    #[arg(long)]
    pub daemon: bool,
}

#[derive(Debug, clap::Args)]
pub struct TestArgs {
    /// Number of sequential test runs.
    #[arg(long)]
    pub runs: Option<u32>,

    /// Stop the remaining runs as soon as any completed pair diverges.
    #[arg(long, default_value_t = false)]
    pub fail_fast_on_divergence: bool,

    /// Maximum conditional branch count (e.g. "500M" or "1000000000").
    #[arg(long)]
    pub max_branches: Option<String>,

    /// Per-run timeout in seconds.
    #[arg(long)]
    pub timeout: Option<u64>,

    /// Deterministic guest seed (decimal or 0x-prefixed hex).
    #[arg(long)]
    pub seed: Option<String>,

    /// Push changes before enqueuing.
    #[arg(long)]
    pub auto_push: bool,

    /// Print verbose debug output during test execution.
    #[arg(long, default_value_t = false)]
    pub verbose: bool,
}
