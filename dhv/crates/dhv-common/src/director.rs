use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::GuestMode;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectorSessionSource {
    Artifact { artifact_id: String },
    Snapshot { snapshot_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorArtifact {
    pub artifact_id: String,
    pub workspace: String,
    pub artifact_name: String,
    pub guest_mode: GuestMode,
    pub kernel: String,
    pub initramfs: Option<String>,
    pub base_image: Option<String>,
    pub test_image: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotPolicy {
    #[default]
    ManualOnly,
    OnNamedState,
    BeforeFirstFork,
    OnEviction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorPolicy {
    #[serde(default)]
    pub snapshot_policy: SnapshotPolicy,
    #[serde(default = "default_pause_on_ready")]
    pub pause_on_ready: bool,
}

impl Default for DirectorPolicy {
    fn default() -> Self {
        Self {
            snapshot_policy: SnapshotPolicy::ManualOnly,
            pause_on_ready: default_pause_on_ready(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DirectorSessionState {
    Created,
    Running,
    Paused,
    Exited,
    Destroyed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorSession {
    pub session_id: String,
    pub workspace: String,
    pub vm_id: String,
    pub vcpu_id: u32,
    pub source: DirectorSessionSource,
    pub state: DirectorSessionState,
    pub policy: DirectorPolicy,
    pub parent_execution_node_id: Option<String>,
    pub execution_node_id: Option<String>,
    #[serde(default)]
    pub current_stop: Option<DirectorSnapshotStop>,
    #[serde(default)]
    pub replay_action_id: Option<String>,
    #[serde(default)]
    pub queued_resume_at_ready: bool,
    #[serde(default)]
    pub queued_resume_target_branch_count: Option<u64>,
    #[serde(default)]
    pub queued_resume_target_probe_id: Option<u64>,
    #[serde(default)]
    pub log_stop_pattern: Option<String>,
    #[serde(default)]
    pub heuristic_ready_pattern: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DirectorEventKind {
    SessionCreated,
    SessionStarted,
    SessionPaused,
    SessionResumed,
    SnapshotCreated,
    Ready,
    Stopped,
    SessionExited,
    SessionDestroyed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorSnapshotStop {
    pub kind: DirectorEventKind,
    pub stop_seq: u64,
    pub branch_count: u64,
    pub vtime_ns: u64,
    pub probe_id: u64,
    #[serde(default)]
    pub probe_arg0: Option<u64>,
    pub vcpu_id: u32,
    #[serde(default)]
    pub probe_arg1: Option<u64>,
    #[serde(default)]
    pub probe_arg2: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorSnapshot {
    pub snapshot_id: String,
    pub session_id: String,
    pub workspace: String,
    pub vm_id: String,
    pub name: Option<String>,
    pub path: String,
    pub execution_node_id: Option<String>,
    #[serde(default)]
    pub replay_action_id: Option<String>,
    pub stop: Option<DirectorSnapshotStop>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorExecutionNode {
    pub execution_node_id: String,
    pub workspace: String,
    pub session_id: String,
    pub parent_execution_node_id: Option<String>,
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub replay_action_id: Option<String>,
    pub vm_id: String,
    pub vcpu_id: u32,
    pub kind: DirectorEventKind,
    pub stop_seq: u64,
    pub branch_count: u64,
    pub vtime_ns: u64,
    pub probe_id: u64,
    #[serde(default)]
    pub probe_arg0: Option<u64>,
    #[serde(default)]
    pub probe_arg1: Option<u64>,
    #[serde(default)]
    pub probe_arg2: Option<u64>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorExecutionTreeLevel {
    pub node: DirectorExecutionNode,
    pub child_sessions: Vec<DirectorSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorExecutionTree {
    pub root_session_id: Option<String>,
    pub levels: Vec<DirectorExecutionTreeLevel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DirectorReplayActionKind {
    CreateFromArtifact {
        artifact_id: String,
    },
    CreateFromSnapshot {
        snapshot_id: String,
        source_execution_node_id: Option<String>,
    },
    ForkFromSnapshot {
        snapshot_id: String,
        parent_execution_node_id: Option<String>,
    },
    Pause {
        from_state: DirectorSessionState,
        to_state: DirectorSessionState,
    },
    Resume {
        from_state: DirectorSessionState,
        to_state: DirectorSessionState,
        #[serde(default)]
        target_branch_count: Option<u64>,
        #[serde(default)]
        target_probe_id: Option<u64>,
    },
    Destroy,
    Stop {
        stop_kind: DirectorEventKind,
        stop_seq: u64,
        branch_count: u64,
        vtime_ns: u64,
        probe_id: u64,
        #[serde(default)]
        probe_arg0: Option<u64>,
        vcpu_id: u32,
        #[serde(default)]
        probe_arg1: Option<u64>,
        #[serde(default)]
        probe_arg2: Option<u64>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorReplayAction {
    pub replay_action_id: String,
    pub workspace: String,
    pub session_id: String,
    pub parent_replay_action_id: Option<String>,
    pub execution_node_id: Option<String>,
    pub at: DateTime<Utc>,
    pub kind: DirectorReplayActionKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorReplayPath {
    pub target_replay_action_id: String,
    pub actions: Vec<DirectorReplayAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorEvent {
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub session_id: String,
    pub vm_id: String,
    pub vcpu_id: u32,
    pub kind: DirectorEventKind,
    pub state: DirectorSessionState,
    pub stop_seq: Option<u64>,
    pub branch_count: Option<u64>,
    pub vtime_ns: Option<u64>,
    pub probe_id: Option<u64>,
    #[serde(default)]
    pub probe_arg0: Option<u64>,
    #[serde(default)]
    pub probe_arg1: Option<u64>,
    #[serde(default)]
    pub probe_arg2: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DirectorRequest {
    ListArtifacts {
        workspace: String,
    },
    GetArtifact {
        workspace: String,
        artifact_id: String,
    },
    RegisterArtifact {
        workspace: String,
        artifact_name: String,
    },
    CreateSnapshot {
        workspace: String,
        session_id: String,
        name: Option<String>,
    },
    ListSnapshots {
        workspace: String,
        session_id: Option<String>,
    },
    GetSnapshot {
        workspace: String,
        snapshot_id: String,
    },
    DeleteSnapshot {
        workspace: String,
        snapshot_id: String,
    },
    ListExecutionNodes {
        workspace: String,
        session_id: Option<String>,
        parent_execution_node_id: Option<String>,
    },
    GetExecutionNode {
        workspace: String,
        execution_node_id: String,
    },
    GetExecutionTree {
        workspace: String,
        session_id: Option<String>,
        execution_node_id: Option<String>,
    },
    GetReplayPath {
        workspace: String,
        session_id: Option<String>,
        execution_node_id: Option<String>,
        snapshot_id: Option<String>,
    },
    ForkSession {
        workspace: String,
        session_id: Option<String>,
        execution_node_id: Option<String>,
        snapshot_id: Option<String>,
        snapshot_name: Option<String>,
        #[serde(default)]
        policy: DirectorPolicy,
    },
    QueueResumeAtReady {
        workspace: String,
        session_id: String,
        target_branch_count: Option<u64>,
        target_probe_id: Option<u64>,
    },
    ListChildSessions {
        workspace: String,
        parent_execution_node_id: String,
    },
    CreateSession {
        workspace: String,
        source: DirectorSessionSource,
        #[serde(default)]
        policy: DirectorPolicy,
    },
    ListSessions {
        workspace: String,
        include_destroyed: bool,
    },
    GetSession {
        workspace: String,
        session_id: String,
        include_destroyed: bool,
    },
    SetSessionPolicy {
        workspace: String,
        session_id: String,
        snapshot_policy: Option<SnapshotPolicy>,
        pause_on_ready: Option<bool>,
    },
    StartSession {
        workspace: String,
        session_id: String,
    },
    PauseSession {
        workspace: String,
        session_id: String,
    },
    ResumeSession {
        workspace: String,
        session_id: String,
        expected_stop_seq: Option<u64>,
        target_branch_count: Option<u64>,
        target_probe_id: Option<u64>,
    },
    DestroySession {
        workspace: String,
        session_id: String,
    },
    SubscribeEvents {
        workspace: String,
        session_id: Option<String>,
        from_seq: Option<u64>,
    },
    GetEventHistory {
        workspace: String,
        session_id: Option<String>,
        from_seq: Option<u64>,
        limit: Option<usize>,
    },
    GetRegisters {
        workspace: String,
        session_id: String,
        vcpu_id: u32,
    },
    GetSessionLogs {
        workspace: String,
        session_id: String,
        tail_lines: Option<usize>,
    },
    ReadMemory {
        workspace: String,
        session_id: String,
        gpa: u64,
        len: usize,
    },
    WriteMemory {
        workspace: String,
        session_id: String,
        gpa: u64,
        data: Vec<u8>,
    },
    WriteRegisters {
        workspace: String,
        session_id: String,
        registers: Vec<(String, u64)>,
    },
    SetLogPatterns {
        workspace: String,
        session_id: String,
        log_stop_pattern: Option<String>,
        heuristic_ready_pattern: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DirectorResponse {
    Artifacts { artifacts: Vec<DirectorArtifact> },
    Artifact { artifact: DirectorArtifact },
    ArtifactRegistered { artifact: DirectorArtifact },
    SnapshotCreated { snapshot: DirectorSnapshot },
    Snapshots { snapshots: Vec<DirectorSnapshot> },
    Snapshot { snapshot: DirectorSnapshot },
    SnapshotDeleted { snapshot_id: String },
    ExecutionNodes { nodes: Vec<DirectorExecutionNode> },
    ExecutionNode { node: DirectorExecutionNode },
    ExecutionTree { tree: DirectorExecutionTree },
    ReplayPath { path: DirectorReplayPath },
    SessionForked { session: DirectorSession },
    SessionCreated { session: DirectorSession },
    Sessions { sessions: Vec<DirectorSession> },
    Session { session: DirectorSession },
    SessionDestroyed { session_id: String },
    Subscribed { next_seq: u64 },
    Event { event: DirectorEvent },
    EventHistory { events: Vec<DirectorEvent> },
    Registers { registers: DirectorRegisters },
    SessionLogs { logs: DirectorSessionLogs },
    Memory { data: Vec<u8> },
    Ok,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorSessionLogs {
    pub session_id: String,
    pub vm_id: String,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectorRegisters {
    pub session_id: String,
    pub vm_id: String,
    pub vcpu_id: u32,
    pub rip: Option<u64>,
    pub rsp: Option<u64>,
    pub rax: Option<u64>,
    pub rbx: Option<u64>,
    pub rcx: Option<u64>,
    pub rdx: Option<u64>,
    pub rsi: Option<u64>,
    pub rdi: Option<u64>,
    pub rbp: Option<u64>,
    pub r8: Option<u64>,
    pub r9: Option<u64>,
    pub r10: Option<u64>,
    pub r11: Option<u64>,
    pub r12: Option<u64>,
    pub r13: Option<u64>,
    pub r14: Option<u64>,
    pub r15: Option<u64>,
    pub rflags: Option<u64>,
}

fn default_pause_on_ready() -> bool {
    true
}
