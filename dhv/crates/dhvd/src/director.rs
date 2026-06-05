use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use dhv_common::config::{Config, GuestMode};
use dhv_common::director::{
    DirectorArtifact, DirectorEvent, DirectorEventKind, DirectorExecutionNode,
    DirectorExecutionTree, DirectorExecutionTreeLevel, DirectorPolicy, DirectorReplayAction,
    DirectorReplayActionKind, DirectorReplayPath, DirectorRequest, DirectorResponse,
    DirectorSession, DirectorSessionSource, DirectorSessionState, DirectorSnapshot,
    DirectorSnapshotStop, SnapshotPolicy,
};
use dhv_common::protocol::{ServerMessage, write_message};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::net::UnixStream;
use tokio::sync::{Mutex, Notify};
use tokio::time::{Duration, timeout};
use uuid::Uuid;

use crate::director_runner::DirectorRuntimeHandle;

pub struct DirectorService {
    config: Config,
    inner: Mutex<DirectorState>,
    events_changed: Notify,
}

const DIRECTOR_PAUSE_TIMEOUT: Duration = Duration::from_secs(10);

struct DirectorState {
    sessions: HashMap<String, DirectorSession>,
    runtimes: HashMap<String, DirectorRuntimeHandle>,
    starting_sessions: HashSet<String>,
    pause_requests: HashSet<String>,
    snapshots: HashMap<String, DirectorSnapshot>,
    execution_nodes: HashMap<String, DirectorExecutionNode>,
    replay_actions: HashMap<String, DirectorReplayAction>,
    events: Vec<DirectorEvent>,
    next_seq: u64,
}

#[derive(Serialize, Deserialize)]
struct PersistedDirectorState {
    sessions: Vec<DirectorSession>,
    snapshots: Vec<DirectorSnapshot>,
    execution_nodes: Vec<DirectorExecutionNode>,
    #[serde(default)]
    replay_actions: Vec<DirectorReplayAction>,
    events: Vec<DirectorEvent>,
    next_seq: u64,
}

#[derive(Clone)]
struct EventDetails {
    stop_seq: Option<u64>,
    branch_count: Option<u64>,
    vtime_ns: Option<u64>,
    probe_id: Option<u64>,
    probe_arg0: Option<u64>,
    probe_arg1: Option<u64>,
    probe_arg2: Option<u64>,
}

impl EventDetails {
    fn none() -> Self {
        Self {
            stop_seq: None,
            branch_count: None,
            vtime_ns: None,
            probe_id: None,
            probe_arg0: None,
            probe_arg1: None,
            probe_arg2: None,
        }
    }
}

impl DirectorService {
    pub fn new(config: Config) -> Self {
        let persisted = load_persisted_state(&config).unwrap_or_else(|e| {
            tracing::warn!("failed to load director state: {}", e);
            DirectorState {
                sessions: HashMap::new(),
                runtimes: HashMap::new(),
                starting_sessions: HashSet::new(),
                pause_requests: HashSet::new(),
                snapshots: HashMap::new(),
                execution_nodes: HashMap::new(),
                replay_actions: HashMap::new(),
                events: Vec::new(),
                next_seq: 1,
            }
        });
        Self {
            config,
            inner: Mutex::new(persisted),
            events_changed: Notify::new(),
        }
    }

    async fn persist_state(&self) {
        let persisted = {
            let inner = self.inner.lock().await;
            PersistedDirectorState {
                sessions: inner.sessions.values().cloned().collect(),
                snapshots: inner.snapshots.values().cloned().collect(),
                execution_nodes: inner.execution_nodes.values().cloned().collect(),
                replay_actions: inner.replay_actions.values().cloned().collect(),
                events: inner.events.clone(),
                next_seq: inner.next_seq,
            }
        };

        if let Err(e) = write_persisted_state(&self.config, &persisted) {
            tracing::warn!("failed to persist director state: {}", e);
        }
    }

    pub async fn handle_request(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        request: DirectorRequest,
    ) -> Result<()> {
        match request {
            DirectorRequest::ListArtifacts { workspace } => {
                self.handle_list_artifacts(stream, &workspace).await
            }
            DirectorRequest::GetArtifact {
                workspace,
                artifact_id,
            } => {
                self.handle_get_artifact(stream, &workspace, &artifact_id)
                    .await
            }
            DirectorRequest::RegisterArtifact {
                workspace,
                artifact_name,
            } => {
                self.handle_register_artifact(stream, &workspace, &artifact_name)
                    .await
            }
            DirectorRequest::CreateSnapshot {
                workspace,
                session_id,
                name,
            } => {
                self.handle_create_snapshot(stream, &workspace, &session_id, name)
                    .await
            }
            DirectorRequest::ListSnapshots {
                workspace,
                session_id,
            } => {
                self.handle_list_snapshots(stream, &workspace, session_id.as_deref())
                    .await
            }
            DirectorRequest::GetSnapshot {
                workspace,
                snapshot_id,
            } => {
                self.handle_get_snapshot(stream, &workspace, &snapshot_id)
                    .await
            }
            DirectorRequest::DeleteSnapshot {
                workspace,
                snapshot_id,
            } => {
                self.handle_delete_snapshot(stream, &workspace, &snapshot_id)
                    .await
            }
            DirectorRequest::ListExecutionNodes {
                workspace,
                session_id,
                parent_execution_node_id,
            } => {
                self.handle_list_execution_nodes(
                    stream,
                    &workspace,
                    session_id.as_deref(),
                    parent_execution_node_id.as_deref(),
                )
                .await
            }
            DirectorRequest::GetExecutionNode {
                workspace,
                execution_node_id,
            } => {
                self.handle_get_execution_node(stream, &workspace, &execution_node_id)
                    .await
            }
            DirectorRequest::GetExecutionTree {
                workspace,
                session_id,
                execution_node_id,
            } => {
                self.handle_get_execution_tree(
                    stream,
                    &workspace,
                    session_id.as_deref(),
                    execution_node_id.as_deref(),
                )
                .await
            }
            DirectorRequest::GetReplayPath {
                workspace,
                session_id,
                execution_node_id,
                snapshot_id,
            } => {
                self.handle_get_replay_path(
                    stream,
                    &workspace,
                    session_id.as_deref(),
                    execution_node_id.as_deref(),
                    snapshot_id.as_deref(),
                )
                .await
            }
            DirectorRequest::ForkSession {
                workspace,
                session_id,
                execution_node_id,
                snapshot_id,
                snapshot_name,
                policy,
            } => {
                self.handle_fork_session(
                    stream,
                    &workspace,
                    session_id.as_deref(),
                    execution_node_id.as_deref(),
                    snapshot_id.as_deref(),
                    snapshot_name.as_deref(),
                    policy,
                )
                .await
            }
            DirectorRequest::QueueResumeAtReady {
                workspace,
                session_id,
                target_branch_count,
                target_probe_id,
            } => {
                self.handle_queue_resume_at_ready(
                    stream,
                    &workspace,
                    &session_id,
                    target_branch_count,
                    target_probe_id,
                )
                .await
            }
            DirectorRequest::ListChildSessions {
                workspace,
                parent_execution_node_id,
            } => {
                self.handle_list_child_sessions(stream, &workspace, &parent_execution_node_id)
                    .await
            }
            DirectorRequest::CreateSession {
                workspace,
                source,
                policy,
            } => {
                self.handle_create_session(stream, workspace, source, policy)
                    .await
            }
            DirectorRequest::ListSessions {
                workspace,
                include_destroyed,
            } => {
                self.handle_list_sessions(stream, &workspace, include_destroyed)
                    .await
            }
            DirectorRequest::GetSession {
                workspace,
                session_id,
                include_destroyed,
            } => {
                self.handle_get_session(stream, &workspace, &session_id, include_destroyed)
                    .await
            }
            DirectorRequest::SetSessionPolicy {
                workspace,
                session_id,
                snapshot_policy,
                pause_on_ready,
            } => {
                self.handle_set_session_policy(
                    stream,
                    &workspace,
                    &session_id,
                    snapshot_policy,
                    pause_on_ready,
                )
                .await
            }
            DirectorRequest::StartSession {
                workspace,
                session_id,
            } => {
                self.handle_start_session(stream, &workspace, &session_id)
                    .await
            }
            DirectorRequest::PauseSession {
                workspace,
                session_id,
            } => {
                self.handle_pause_session(stream, &workspace, &session_id)
                    .await
            }
            DirectorRequest::ResumeSession {
                workspace,
                session_id,
                expected_stop_seq,
                target_branch_count,
                target_probe_id,
            } => {
                self.handle_resume_session(
                    stream,
                    &workspace,
                    &session_id,
                    expected_stop_seq,
                    target_branch_count,
                    target_probe_id,
                )
                .await
            }
            DirectorRequest::DestroySession {
                workspace,
                session_id,
            } => {
                self.handle_destroy_session(stream, &workspace, &session_id)
                    .await
            }
            DirectorRequest::SubscribeEvents {
                workspace,
                session_id,
                from_seq,
            } => {
                self.handle_subscribe_events(stream, &workspace, session_id.as_deref(), from_seq)
                    .await
            }
            DirectorRequest::GetEventHistory {
                workspace,
                session_id,
                from_seq,
                limit,
            } => {
                self.handle_get_event_history(
                    stream,
                    &workspace,
                    session_id.as_deref(),
                    from_seq,
                    limit,
                )
                .await
            }
            DirectorRequest::GetRegisters {
                workspace,
                session_id,
                vcpu_id,
            } => {
                self.handle_get_registers(stream, &workspace, &session_id, vcpu_id)
                    .await
            }
            DirectorRequest::GetSessionLogs {
                workspace,
                session_id,
                tail_lines,
            } => {
                self.handle_get_session_logs(stream, &workspace, &session_id, tail_lines)
                    .await
            }
            DirectorRequest::ReadMemory {
                workspace,
                session_id,
                gpa,
                len,
            } => {
                self.handle_read_memory(stream, &workspace, &session_id, gpa, len)
                    .await
            }
            DirectorRequest::WriteMemory {
                workspace,
                session_id,
                gpa,
                data,
            } => {
                self.handle_write_memory(stream, &workspace, &session_id, gpa, data)
                    .await
            }
            DirectorRequest::WriteRegisters {
                workspace,
                session_id,
                registers,
            } => {
                self.handle_write_registers(stream, &workspace, &session_id, registers)
                    .await
            }
            DirectorRequest::SetLogPatterns {
                workspace,
                session_id,
                log_stop_pattern,
                heuristic_ready_pattern,
            } => {
                self.handle_set_log_patterns(
                    stream,
                    &workspace,
                    &session_id,
                    log_stop_pattern,
                    heuristic_ready_pattern,
                )
                .await
            }
        }
    }

    async fn handle_create_session(
        &self,
        stream: &mut UnixStream,
        workspace: String,
        source: DirectorSessionSource,
        policy: DirectorPolicy,
    ) -> Result<()> {
        match &source {
            DirectorSessionSource::Artifact { artifact_id } => {
                let artifact = self
                    .get_artifact(artifact_id)
                    .await?
                    .ok_or_else(|| anyhow!("director artifact {} not found", artifact_id))?;
                if artifact.workspace != workspace {
                    bail!(
                        "director artifact {} belongs to workspace {}, not {}",
                        artifact_id,
                        artifact.workspace,
                        workspace
                    );
                }
            }
            DirectorSessionSource::Snapshot { snapshot_id } => {
                let snapshot = self
                    .get_snapshot(snapshot_id)
                    .await?
                    .ok_or_else(|| anyhow!("director snapshot {} not found", snapshot_id))?;
                if snapshot.workspace != workspace {
                    bail!(
                        "director snapshot {} belongs to workspace {}, not {}",
                        snapshot_id,
                        snapshot.workspace,
                        workspace
                    );
                }
            }
        }

        let now = Utc::now();
        let session_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let replay_action_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let (replay_kind, parent_execution_node_id, parent_replay_action_id) = match &source {
            DirectorSessionSource::Artifact { artifact_id } => (
                DirectorReplayActionKind::CreateFromArtifact {
                    artifact_id: artifact_id.clone(),
                },
                None,
                None,
            ),
            DirectorSessionSource::Snapshot { snapshot_id } => {
                let snapshot = self
                    .get_snapshot(snapshot_id)
                    .await?
                    .ok_or_else(|| anyhow!("director snapshot {} not found", snapshot_id))?;
                (
                    DirectorReplayActionKind::CreateFromSnapshot {
                        snapshot_id: snapshot_id.clone(),
                        source_execution_node_id: snapshot.execution_node_id.clone(),
                    },
                    snapshot.execution_node_id,
                    snapshot.replay_action_id,
                )
            }
        };
        let session = DirectorSession {
            session_id: session_id.clone(),
            workspace,
            vm_id: format!("vm-{}", &session_id),
            vcpu_id: 0,
            source,
            state: DirectorSessionState::Created,
            policy,
            parent_execution_node_id,
            execution_node_id: None,
            current_stop: None,
            replay_action_id: Some(replay_action_id.clone()),
            queued_resume_at_ready: false,
            queued_resume_target_branch_count: None,
            queued_resume_target_probe_id: None,
            log_stop_pattern: None,
            heuristic_ready_pattern: None,
            created_at: now,
            updated_at: now,
        };

        {
            let mut inner = self.inner.lock().await;
            inner.replay_actions.insert(
                replay_action_id.clone(),
                DirectorReplayAction {
                    replay_action_id,
                    workspace: session.workspace.clone(),
                    session_id: session.session_id.clone(),
                    parent_replay_action_id,
                    execution_node_id: None,
                    at: now,
                    kind: replay_kind,
                },
            );
            inner.sessions.insert(session_id, session.clone());
            Self::append_event_locked(
                &mut inner,
                &session,
                DirectorEventKind::SessionCreated,
                EventDetails::none(),
            );
        }
        self.events_changed.notify_waiters();
        self.persist_state().await;

        self.write_response(stream, DirectorResponse::SessionCreated { session })
            .await
    }

    async fn handle_list_artifacts(&self, stream: &mut UnixStream, workspace: &str) -> Result<()> {
        let mut artifacts = self.list_artifacts(Some(workspace)).await?;
        artifacts.sort_by(|a, b| {
            a.workspace
                .cmp(&b.workspace)
                .then(a.created_at.cmp(&b.created_at))
                .then(a.artifact_id.cmp(&b.artifact_id))
        });

        self.write_response(stream, DirectorResponse::Artifacts { artifacts })
            .await
    }

    async fn handle_get_artifact(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        artifact_id: &str,
    ) -> Result<()> {
        let artifact = self
            .get_artifact(artifact_id)
            .await?
            .ok_or_else(|| anyhow!("director artifact {} not found", artifact_id))?;
        if artifact.workspace != workspace {
            bail!(
                "director artifact {} belongs to workspace {}, not {}",
                artifact_id,
                artifact.workspace,
                workspace
            );
        }

        self.write_response(stream, DirectorResponse::Artifact { artifact })
            .await
    }

    async fn handle_register_artifact(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        artifact_name: &str,
    ) -> Result<()> {
        validate_artifact_name(artifact_name)?;
        let artifact = self.register_artifact(workspace, artifact_name).await?;
        self.write_response(stream, DirectorResponse::ArtifactRegistered { artifact })
            .await
    }

    async fn handle_create_snapshot(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        name: Option<String>,
    ) -> Result<()> {
        let snapshot = self
            .create_snapshot_for_session(workspace, session_id, name)
            .await?;

        self.write_response(stream, DirectorResponse::SnapshotCreated { snapshot })
            .await
    }

    async fn create_snapshot_for_session(
        &self,
        workspace: &str,
        session_id: &str,
        name: Option<String>,
    ) -> Result<DirectorSnapshot> {
        let session = self
            .get_session(session_id)
            .await
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                session.workspace,
                workspace
            );
        }
        if session.state != DirectorSessionState::Paused {
            bail!(
                "director session {} is {:?}; expected {:?}",
                session_id,
                session.state,
                DirectorSessionState::Paused
            );
        }
        {
            let inner = self.inner.lock().await;
            if !inner.runtimes.contains_key(session_id) {
                bail!(
                    "director session {} is paused in persisted state but has no live runtime; create the snapshot before restarting dhvd or recreate the paused session",
                    session_id
                );
            }
        }

        let stop = self.latest_snapshot_stop(session_id).await;
        let execution_node_id = self.latest_execution_node_id(session_id).await;
        let snapshot = crate::director_runner::create_snapshot(
            &self.config,
            &session,
            name,
            stop,
            execution_node_id.clone(),
        )
        .await?;
        let replay_action_id = session.replay_action_id.clone();
        let mut snapshot = snapshot;
        snapshot.replay_action_id = replay_action_id;
        {
            let mut inner = self.inner.lock().await;
            if let Some(execution_node_id) = &execution_node_id
                && let Some(node) = inner.execution_nodes.get_mut(execution_node_id)
            {
                node.snapshot_id = Some(snapshot.snapshot_id.clone());
            }
            inner
                .snapshots
                .insert(snapshot.snapshot_id.clone(), snapshot.clone());
            Self::append_event_locked(
                &mut inner,
                &session,
                DirectorEventKind::SnapshotCreated,
                EventDetails::none(),
            );
        }
        self.events_changed.notify_waiters();
        self.persist_state().await;

        Ok(snapshot)
    }

    async fn handle_list_snapshots(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: Option<&str>,
    ) -> Result<()> {
        let mut snapshots = {
            let inner = self.inner.lock().await;
            inner
                .snapshots
                .values()
                .filter(|snapshot| {
                    snapshot.workspace == workspace
                        && session_id
                            .map(|session_id| snapshot.session_id == session_id)
                            .unwrap_or(true)
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        snapshots.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.snapshot_id.cmp(&b.snapshot_id))
        });

        self.write_response(stream, DirectorResponse::Snapshots { snapshots })
            .await
    }

    async fn handle_get_snapshot(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        snapshot_id: &str,
    ) -> Result<()> {
        let snapshot = {
            let inner = self.inner.lock().await;
            inner.snapshots.get(snapshot_id).cloned()
        }
        .ok_or_else(|| anyhow!("director snapshot {} not found", snapshot_id))?;
        if snapshot.workspace != workspace {
            bail!(
                "director snapshot {} belongs to workspace {}, not {}",
                snapshot_id,
                snapshot.workspace,
                workspace
            );
        }

        self.write_response(stream, DirectorResponse::Snapshot { snapshot })
            .await
    }

    async fn handle_list_execution_nodes(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: Option<&str>,
        parent_execution_node_id: Option<&str>,
    ) -> Result<()> {
        let mut nodes = {
            let inner = self.inner.lock().await;
            inner
                .execution_nodes
                .values()
                .filter(|node| node.workspace == workspace)
                .filter(|node| session_id.map(|id| node.session_id == id).unwrap_or(true))
                .filter(|node| {
                    parent_execution_node_id
                        .map(|id| node.parent_execution_node_id.as_deref() == Some(id))
                        .unwrap_or(true)
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        nodes.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.execution_node_id.cmp(&b.execution_node_id))
        });

        self.write_response(stream, DirectorResponse::ExecutionNodes { nodes })
            .await
    }

    async fn handle_get_execution_node(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        execution_node_id: &str,
    ) -> Result<()> {
        let node = {
            let inner = self.inner.lock().await;
            inner.execution_nodes.get(execution_node_id).cloned()
        }
        .ok_or_else(|| anyhow!("execution node {} not found", execution_node_id))?;
        if node.workspace != workspace {
            bail!(
                "execution node {} belongs to workspace {}, not {}",
                execution_node_id,
                node.workspace,
                workspace
            );
        }

        self.write_response(stream, DirectorResponse::ExecutionNode { node })
            .await
    }

    async fn handle_get_execution_tree(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: Option<&str>,
        execution_node_id: Option<&str>,
    ) -> Result<()> {
        if session_id.is_none() && execution_node_id.is_none() {
            bail!("execution tree requires a session id or execution node id");
        }

        let tree = {
            let inner = self.inner.lock().await;
            let start_node_id = if let Some(execution_node_id) = execution_node_id {
                execution_node_id.to_string()
            } else {
                let session_id = session_id.ok_or_else(|| {
                    anyhow!("execution tree requires a session id or execution node id")
                })?;
                let session = inner
                    .sessions
                    .get(session_id)
                    .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
                if session.workspace != workspace {
                    bail!(
                        "director session {} belongs to workspace {}, not {}",
                        session_id,
                        session.workspace,
                        workspace
                    );
                }
                session
                    .execution_node_id
                    .clone()
                    .or_else(|| session.parent_execution_node_id.clone())
                    .ok_or_else(|| {
                        anyhow!(
                            "director session {} has no execution tree node to inspect",
                            session_id
                        )
                    })?
            };

            let mut lineage = Vec::new();
            let mut current = inner
                .execution_nodes
                .get(&start_node_id)
                .cloned()
                .ok_or_else(|| anyhow!("execution node {} not found", start_node_id))?;
            if current.workspace != workspace {
                bail!(
                    "execution node {} belongs to workspace {}, not {}",
                    start_node_id,
                    current.workspace,
                    workspace
                );
            }

            loop {
                lineage.push(current.clone());
                let Some(parent_id) = current.parent_execution_node_id.clone() else {
                    break;
                };
                current = inner
                    .execution_nodes
                    .get(&parent_id)
                    .cloned()
                    .ok_or_else(|| anyhow!("execution node {} not found", parent_id))?;
                if current.workspace != workspace {
                    bail!(
                        "execution node {} belongs to workspace {}, not {}",
                        parent_id,
                        current.workspace,
                        workspace
                    );
                }
            }
            lineage.reverse();

            let root_session_id = lineage.first().map(|node| node.session_id.clone());
            let mut levels = Vec::with_capacity(lineage.len());
            for node in lineage {
                let mut child_sessions = inner
                    .sessions
                    .values()
                    .filter(|session| {
                        session.workspace == workspace
                            && session.parent_execution_node_id.as_deref()
                                == Some(node.execution_node_id.as_str())
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                child_sessions.sort_by(|a, b| {
                    a.created_at
                        .cmp(&b.created_at)
                        .then(a.session_id.cmp(&b.session_id))
                });
                levels.push(DirectorExecutionTreeLevel {
                    node,
                    child_sessions,
                });
            }

            DirectorExecutionTree {
                root_session_id,
                levels,
            }
        };

        self.write_response(stream, DirectorResponse::ExecutionTree { tree })
            .await
    }

    async fn handle_get_replay_path(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: Option<&str>,
        execution_node_id: Option<&str>,
        snapshot_id: Option<&str>,
    ) -> Result<()> {
        if session_id.is_none() && execution_node_id.is_none() && snapshot_id.is_none() {
            bail!("replay path requires a session id, execution node id, or snapshot id");
        }

        let path = {
            let inner = self.inner.lock().await;
            let target_replay_action_id = if let Some(snapshot_id) = snapshot_id {
                let snapshot = inner
                    .snapshots
                    .get(snapshot_id)
                    .ok_or_else(|| anyhow!("director snapshot {} not found", snapshot_id))?;
                if snapshot.workspace != workspace {
                    bail!(
                        "director snapshot {} belongs to workspace {}, not {}",
                        snapshot_id,
                        snapshot.workspace,
                        workspace
                    );
                }
                snapshot.replay_action_id.clone().ok_or_else(|| {
                    anyhow!("director snapshot {} has no replay action", snapshot_id)
                })?
            } else if let Some(execution_node_id) = execution_node_id {
                let node = inner
                    .execution_nodes
                    .get(execution_node_id)
                    .ok_or_else(|| anyhow!("execution node {} not found", execution_node_id))?;
                if node.workspace != workspace {
                    bail!(
                        "execution node {} belongs to workspace {}, not {}",
                        execution_node_id,
                        node.workspace,
                        workspace
                    );
                }
                node.replay_action_id.clone().ok_or_else(|| {
                    anyhow!("execution node {} has no replay action", execution_node_id)
                })?
            } else {
                let session_id = session_id.ok_or_else(|| {
                    anyhow!("replay path requires a session id, execution node id, or snapshot id")
                })?;
                let session = inner
                    .sessions
                    .get(session_id)
                    .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
                if session.workspace != workspace {
                    bail!(
                        "director session {} belongs to workspace {}, not {}",
                        session_id,
                        session.workspace,
                        workspace
                    );
                }
                session
                    .replay_action_id
                    .clone()
                    .or_else(|| {
                        session
                            .execution_node_id
                            .as_deref()
                            .and_then(|node_id| inner.execution_nodes.get(node_id))
                            .and_then(|node| node.replay_action_id.clone())
                    })
                    .or_else(|| {
                        session
                            .parent_execution_node_id
                            .as_deref()
                            .and_then(|node_id| inner.execution_nodes.get(node_id))
                            .and_then(|node| node.replay_action_id.clone())
                    })
                    .ok_or_else(|| anyhow!("director session {} has no replay path", session_id))?
            };

            let mut actions = Vec::new();
            let mut current_id = Some(target_replay_action_id.clone());
            while let Some(action_id) = current_id {
                let action = inner
                    .replay_actions
                    .get(&action_id)
                    .cloned()
                    .ok_or_else(|| anyhow!("replay action {} not found", action_id))?;
                current_id = action.parent_replay_action_id.clone();
                actions.push(action);
            }
            actions.reverse();

            DirectorReplayPath {
                target_replay_action_id,
                actions,
            }
        };

        self.write_response(stream, DirectorResponse::ReplayPath { path })
            .await
    }

    async fn handle_fork_session(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: Option<&str>,
        execution_node_id: Option<&str>,
        snapshot_id: Option<&str>,
        snapshot_name: Option<&str>,
        policy: DirectorPolicy,
    ) -> Result<()> {
        if session_id.is_none()
            && execution_node_id.is_none()
            && snapshot_id.is_none()
            && snapshot_name.is_none()
        {
            bail!("fork requires a session id, execution node id, snapshot id, or snapshot name");
        }

        let (workspace, snapshot, parent_execution_node_id, parent_replay_action_id) = if let Some(
            snapshot_id,
        ) =
            snapshot_id
        {
            let snapshot = self
                .get_snapshot(snapshot_id)
                .await?
                .ok_or_else(|| anyhow!("director snapshot {} not found", snapshot_id))?;
            if snapshot.workspace != workspace {
                bail!(
                    "director snapshot {} belongs to workspace {}, not {}",
                    snapshot_id,
                    snapshot.workspace,
                    workspace
                );
            }
            (
                snapshot.workspace.clone(),
                snapshot.clone(),
                snapshot.execution_node_id.clone(),
                snapshot.replay_action_id.clone(),
            )
        } else if let Some(snapshot_name) = snapshot_name {
            let snapshot = self
                .resolve_snapshot_by_name(workspace, snapshot_name)
                .await?;
            (
                snapshot.workspace.clone(),
                snapshot.clone(),
                snapshot.execution_node_id.clone(),
                snapshot.replay_action_id.clone(),
            )
        } else {
            let parent_session_id = if let Some(parent_session_id) = session_id {
                parent_session_id.to_string()
            } else {
                let target_node_id = execution_node_id.ok_or_else(|| {
                    anyhow!("fork requires a session id, execution node id, or snapshot id")
                })?;
                let inner = self.inner.lock().await;
                inner
                    .execution_nodes
                    .get(target_node_id)
                    .map(|node| node.session_id.clone())
                    .ok_or_else(|| anyhow!("execution node {} not found", target_node_id))?
            };
            let parent_session = self
                .get_session(&parent_session_id)
                .await
                .ok_or_else(|| anyhow!("director session {} not found", parent_session_id))?;
            if parent_session.workspace != workspace {
                bail!(
                    "director session {} belongs to workspace {}, not {}",
                    parent_session_id,
                    parent_session.workspace,
                    workspace
                );
            }

            let target_node_id = execution_node_id
                .map(str::to_string)
                .or_else(|| parent_session.execution_node_id.clone())
                .ok_or_else(|| {
                    anyhow!(
                        "director session {} has no execution node to fork from",
                        parent_session_id
                    )
                })?;

            let mut node = {
                let inner = self.inner.lock().await;
                inner
                    .execution_nodes
                    .get(&target_node_id)
                    .cloned()
                    .ok_or_else(|| anyhow!("execution node {} not found", target_node_id))?
            };
            if node.workspace != workspace {
                bail!(
                    "execution node {} belongs to workspace {}, not {}",
                    target_node_id,
                    node.workspace,
                    workspace
                );
            }
            if node.session_id != parent_session.session_id {
                bail!(
                    "execution node {} does not belong to session {}",
                    target_node_id,
                    parent_session.session_id
                );
            }

            let parent_replay_action_id = node.replay_action_id.clone();

            let snapshot = if let Some(snapshot_id) = node.snapshot_id.clone() {
                self.get_snapshot(&snapshot_id)
                    .await?
                    .ok_or_else(|| anyhow!("director snapshot {} not found", snapshot_id))?
            } else {
                if parent_session.state != DirectorSessionState::Paused {
                    bail!(
                        "director session {} is {:?}; expected {:?}",
                        parent_session_id,
                        parent_session.state,
                        DirectorSessionState::Paused
                    );
                }
                if parent_session.policy.snapshot_policy != SnapshotPolicy::BeforeFirstFork {
                    bail!(
                        "execution node {} has no snapshot; create one explicitly or use --snapshot-policy before-first-fork when creating the parent session",
                        target_node_id
                    );
                }
                {
                    let inner = self.inner.lock().await;
                    if !inner.runtimes.contains_key(&parent_session.session_id) {
                        bail!(
                            "execution node {} has no snapshot and parent session {} has no live runtime; create a snapshot before restarting dhvd or recreate the paused parent session",
                            target_node_id,
                            parent_session.session_id
                        );
                    }
                }
                let name = Some(format!("fork-{}", target_node_id));
                let stop = self.latest_snapshot_stop(&parent_session.session_id).await;
                let snapshot = crate::director_runner::create_snapshot(
                    &self.config,
                    &parent_session,
                    name,
                    stop,
                    Some(target_node_id.clone()),
                )
                .await?;
                let mut snapshot = snapshot;
                snapshot.replay_action_id = parent_replay_action_id.clone();
                {
                    let mut inner = self.inner.lock().await;
                    if let Some(stored_node) = inner.execution_nodes.get_mut(&target_node_id) {
                        stored_node.snapshot_id = Some(snapshot.snapshot_id.clone());
                    }
                    inner
                        .snapshots
                        .insert(snapshot.snapshot_id.clone(), snapshot.clone());
                    Self::append_event_locked(
                        &mut inner,
                        &parent_session,
                        DirectorEventKind::SnapshotCreated,
                        EventDetails::none(),
                    );
                }
                self.events_changed.notify_waiters();
                self.persist_state().await;
                node.snapshot_id = Some(snapshot.snapshot_id.clone());
                snapshot
            };

            (
                parent_session.workspace.clone(),
                snapshot,
                Some(node.execution_node_id.clone()),
                parent_replay_action_id,
            )
        };

        let now = Utc::now();
        let child_session_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let child_replay_action_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let child = DirectorSession {
            session_id: child_session_id.clone(),
            workspace,
            vm_id: format!("vm-{}", &child_session_id),
            vcpu_id: 0,
            source: DirectorSessionSource::Snapshot {
                snapshot_id: snapshot.snapshot_id.clone(),
            },
            state: DirectorSessionState::Created,
            policy,
            parent_execution_node_id,
            execution_node_id: None,
            current_stop: None,
            replay_action_id: Some(child_replay_action_id.clone()),
            queued_resume_at_ready: false,
            queued_resume_target_branch_count: None,
            queued_resume_target_probe_id: None,
            log_stop_pattern: None,
            heuristic_ready_pattern: None,
            created_at: now,
            updated_at: now,
        };

        {
            let mut inner = self.inner.lock().await;
            inner.replay_actions.insert(
                child_replay_action_id.clone(),
                DirectorReplayAction {
                    replay_action_id: child_replay_action_id,
                    workspace: child.workspace.clone(),
                    session_id: child.session_id.clone(),
                    parent_replay_action_id,
                    execution_node_id: None,
                    at: now,
                    kind: DirectorReplayActionKind::ForkFromSnapshot {
                        snapshot_id: snapshot.snapshot_id.clone(),
                        parent_execution_node_id: child.parent_execution_node_id.clone(),
                    },
                },
            );
            inner
                .sessions
                .insert(child_session_id.clone(), child.clone());
            Self::append_event_locked(
                &mut inner,
                &child,
                DirectorEventKind::SessionCreated,
                EventDetails::none(),
            );
        }
        self.events_changed.notify_waiters();
        self.persist_state().await;

        self.write_response(stream, DirectorResponse::SessionForked { session: child })
            .await
    }

    async fn resolve_snapshot_by_name(
        &self,
        workspace: &str,
        snapshot_name: &str,
    ) -> Result<DirectorSnapshot> {
        let inner = self.inner.lock().await;
        let mut matches = inner
            .snapshots
            .values()
            .filter(|snapshot| {
                snapshot.workspace == workspace && snapshot.name.as_deref() == Some(snapshot_name)
            })
            .cloned()
            .collect::<Vec<_>>();
        matches.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.snapshot_id.cmp(&b.snapshot_id))
        });

        let snapshot = matches.pop().ok_or_else(|| {
            anyhow!(
                "director snapshot named {} not found in workspace {}",
                snapshot_name,
                workspace
            )
        })?;
        if matches
            .iter()
            .any(|other| other.created_at == snapshot.created_at)
        {
            bail!(
                "director snapshot name {} is ambiguous in workspace {}; use --snapshot-id instead",
                snapshot_name,
                workspace
            );
        }

        Ok(snapshot)
    }

    async fn handle_list_child_sessions(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        parent_execution_node_id: &str,
    ) -> Result<()> {
        {
            let inner = self.inner.lock().await;
            let node = inner
                .execution_nodes
                .get(parent_execution_node_id)
                .ok_or_else(|| anyhow!("execution node {} not found", parent_execution_node_id))?;
            if node.workspace != workspace {
                bail!(
                    "execution node {} belongs to workspace {}, not {}",
                    parent_execution_node_id,
                    node.workspace,
                    workspace
                );
            }
        }
        let mut sessions = {
            let inner = self.inner.lock().await;
            inner
                .sessions
                .values()
                .filter(|session| {
                    session.workspace == workspace
                        && session.parent_execution_node_id.as_deref()
                            == Some(parent_execution_node_id)
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        sessions.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.session_id.cmp(&b.session_id))
        });

        self.write_response(stream, DirectorResponse::Sessions { sessions })
            .await
    }

    async fn handle_queue_resume_at_ready(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        target_branch_count: Option<u64>,
        target_probe_id: Option<u64>,
    ) -> Result<()> {
        let session = {
            let mut inner = self.inner.lock().await;
            let session = inner
                .sessions
                .get_mut(session_id)
                .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
            if session.workspace != workspace {
                bail!(
                    "director session {} belongs to workspace {}, not {}",
                    session_id,
                    session.workspace,
                    workspace
                );
            }
            if session.state != DirectorSessionState::Created
                && session.state != DirectorSessionState::Paused
            {
                bail!(
                    "director session {} is {:?}; expected {:?} or {:?}",
                    session_id,
                    session.state,
                    DirectorSessionState::Created,
                    DirectorSessionState::Paused
                );
            }
            if let Some(target_branch_count) = target_branch_count
                && let Some(current_stop) = &session.current_stop
                && target_branch_count <= current_stop.branch_count
            {
                bail!(
                    "director session {} is paused at branch_count {}, so target_branch_count must be greater than that",
                    session_id,
                    current_stop.branch_count
                );
            }
            session.queued_resume_at_ready = true;
            session.queued_resume_target_branch_count = target_branch_count;
            session.queued_resume_target_probe_id = target_probe_id;
            session.updated_at = Utc::now();
            session.clone()
        };
        self.persist_state().await;
        self.write_response(stream, DirectorResponse::Session { session })
            .await
    }

    async fn handle_delete_snapshot(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        snapshot_id: &str,
    ) -> Result<()> {
        let snapshot = {
            let mut inner = self.inner.lock().await;
            let snapshot = inner
                .snapshots
                .get(snapshot_id)
                .cloned()
                .ok_or_else(|| anyhow!("director snapshot {} not found", snapshot_id))?;
            if snapshot.workspace != workspace {
                bail!(
                    "director snapshot {} belongs to workspace {}, not {}",
                    snapshot_id,
                    snapshot.workspace,
                    workspace
                );
            }
            if inner.sessions.values().any(|session| {
                session.state != DirectorSessionState::Exited
                    && session.state != DirectorSessionState::Destroyed
                    && matches!(
                        &session.source,
                        DirectorSessionSource::Snapshot { snapshot_id: sid } if sid == snapshot_id
                    )
            }) {
                bail!(
                    "director snapshot {} is still referenced by a session",
                    snapshot_id
                );
            }
            let fallback_snapshot_id = snapshot.execution_node_id.as_deref().and_then(|node_id| {
                inner
                    .snapshots
                    .values()
                    .filter(|candidate| candidate.snapshot_id != snapshot_id)
                    .filter(|candidate| candidate.execution_node_id.as_deref() == Some(node_id))
                    .max_by(|a, b| {
                        a.created_at
                            .cmp(&b.created_at)
                            .then(a.snapshot_id.cmp(&b.snapshot_id))
                    })
                    .map(|candidate| candidate.snapshot_id.clone())
            });
            for node in inner.execution_nodes.values_mut() {
                if node.snapshot_id.as_deref() == Some(snapshot_id) {
                    node.snapshot_id = fallback_snapshot_id.clone();
                }
            }
            inner
                .snapshots
                .remove(snapshot_id)
                .expect("validated snapshot exists")
        };

        remove_snapshot_files(&snapshot)?;
        self.persist_state().await;
        self.write_response(
            stream,
            DirectorResponse::SnapshotDeleted {
                snapshot_id: snapshot_id.to_string(),
            },
        )
        .await
    }

    async fn handle_list_sessions(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        include_destroyed: bool,
    ) -> Result<()> {
        let mut sessions = {
            let inner = self.inner.lock().await;
            inner
                .sessions
                .values()
                .filter(|session| session.workspace == workspace)
                .filter(|session| {
                    include_destroyed || session.state != DirectorSessionState::Destroyed
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        sessions.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.session_id.cmp(&b.session_id))
        });

        self.write_response(stream, DirectorResponse::Sessions { sessions })
            .await
    }

    async fn handle_get_session(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        include_destroyed: bool,
    ) -> Result<()> {
        let session = self
            .get_session(session_id)
            .await
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                session.workspace,
                workspace
            );
        }
        if session.state == DirectorSessionState::Destroyed && !include_destroyed {
            bail!("director session {} not found", session_id);
        }

        self.write_response(stream, DirectorResponse::Session { session })
            .await
    }

    async fn handle_set_session_policy(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        snapshot_policy: Option<SnapshotPolicy>,
        pause_on_ready: Option<bool>,
    ) -> Result<()> {
        let session = {
            let mut inner = self.inner.lock().await;
            let session = inner
                .sessions
                .get_mut(session_id)
                .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
            if session.workspace != workspace {
                bail!(
                    "director session {} belongs to workspace {}, not {}",
                    session_id,
                    session.workspace,
                    workspace
                );
            }
            if session.state == DirectorSessionState::Destroyed {
                bail!("director session {} not found", session_id);
            }
            if let Some(snapshot_policy) = snapshot_policy {
                session.policy.snapshot_policy = snapshot_policy;
            }
            if let Some(pause_on_ready) = pause_on_ready {
                session.policy.pause_on_ready = pause_on_ready;
            }
            session.updated_at = Utc::now();
            session.clone()
        };

        self.persist_state().await;
        self.write_response(stream, DirectorResponse::Session { session })
            .await
    }

    async fn handle_start_session(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
    ) -> Result<()> {
        let initial_session = self
            .get_session(session_id)
            .await
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if initial_session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                initial_session.workspace,
                workspace
            );
        }
        if initial_session.state != DirectorSessionState::Created {
            bail!(
                "director session {} is {:?}; expected {:?}",
                session_id,
                initial_session.state,
                DirectorSessionState::Created
            );
        }
        {
            let mut inner = self.inner.lock().await;
            if let Some(live_session_id) = inner
                .starting_sessions
                .iter()
                .find(|live_session_id| live_session_id.as_str() != session_id)
            {
                bail!(
                    "director session {} cannot start while session {} is still starting; only one live director runtime is supported on this host right now",
                    session_id,
                    live_session_id
                );
            }
            if let Some((live_session_id, _)) = inner
                .runtimes
                .iter()
                .find(|(live_session_id, _)| live_session_id.as_str() != session_id)
            {
                bail!(
                    "director session {} cannot start while session {} still has a live runtime; only one live director runtime is supported on this host right now",
                    session_id,
                    live_session_id
                );
            }
            inner.starting_sessions.insert(session_id.to_string());
        }
        let queued_resume_at_ready = initial_session.queued_resume_at_ready;

        let runtime = match crate::director_runner::start(
            Arc::clone(self),
            self.config.clone(),
            initial_session.clone(),
        )
        .await
        {
            Ok(runtime) => runtime,
            Err(err) => {
                let mut inner = self.inner.lock().await;
                inner.starting_sessions.remove(session_id);
                return Err(err);
            }
        };
        {
            let mut inner = self.inner.lock().await;
            inner.starting_sessions.remove(session_id);
            inner.runtimes.insert(session_id.to_string(), runtime);
        }

        let session = self
            .transition_session(
                session_id,
                DirectorSessionState::Created,
                DirectorSessionState::Running,
                DirectorEventKind::SessionStarted,
                EventDetails::none(),
            )
            .await?;
        self.events_changed.notify_waiters();

        let session = if queued_resume_at_ready {
            match timeout(DIRECTOR_PAUSE_TIMEOUT, async {
                loop {
                    if let Some(session) = self.get_session(session_id).await
                        && !session.queued_resume_at_ready
                    {
                        return session;
                    }
                    self.events_changed.notified().await;
                }
            })
            .await
            {
                Ok(session) => session,
                Err(_) => {
                    return Err(anyhow!(
                        "timed out waiting for director session {} to consume queued resume-at-ready plan",
                        session_id
                    ));
                }
            }
        } else {
            session
        };

        self.write_response(stream, DirectorResponse::Session { session })
            .await
    }

    async fn handle_pause_session(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
    ) -> Result<()> {
        let runtime =
            {
                let inner = self.inner.lock().await;
                let session = inner
                    .sessions
                    .get(session_id)
                    .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
                if session.workspace != workspace {
                    bail!(
                        "director session {} belongs to workspace {}, not {}",
                        session_id,
                        session.workspace,
                        workspace
                    );
                }
                if session.state != DirectorSessionState::Running {
                    bail!(
                        "director session {} is {:?}; expected {:?}",
                        session_id,
                        session.state,
                        DirectorSessionState::Running
                    );
                }
                inner.runtimes.get(session_id).cloned().ok_or_else(|| {
                    anyhow!("director runtime for session {} not found", session_id)
                })?
            };
        {
            let mut inner = self.inner.lock().await;
            inner.pause_requests.insert(session_id.to_string());
        }
        if let Err(err) = crate::director_runner::send_pause(&runtime).await {
            let mut inner = self.inner.lock().await;
            inner.pause_requests.remove(session_id);
            return Err(err);
        }
        let session = timeout(DIRECTOR_PAUSE_TIMEOUT, async {
            loop {
                if let Some(session) = self.get_session(session_id).await
                    && session.state == DirectorSessionState::Paused
                {
                    return session;
                }
                self.events_changed.notified().await;
            }
        })
        .await;
        let session = match session {
            Ok(session) => session,
            Err(_) => {
                let mut inner = self.inner.lock().await;
                inner.pause_requests.remove(session_id);
                return Err(anyhow!(
                    "timed out waiting for director session {} to pause",
                    session_id
                ));
            }
        };

        self.write_response(stream, DirectorResponse::Session { session })
            .await
    }

    async fn handle_resume_session(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        expected_stop_seq: Option<u64>,
        target_branch_count: Option<u64>,
        target_probe_id: Option<u64>,
    ) -> Result<()> {
        let runtime =
            {
                let inner = self.inner.lock().await;
                let session = inner
                    .sessions
                    .get(session_id)
                    .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
                if session.workspace != workspace {
                    bail!(
                        "director session {} belongs to workspace {}, not {}",
                        session_id,
                        session.workspace,
                        workspace
                    );
                }
                if session.state != DirectorSessionState::Paused {
                    bail!(
                        "director session {} is {:?}; expected {:?}",
                        session_id,
                        session.state,
                        DirectorSessionState::Paused
                    );
                }
                inner.runtimes.get(session_id).cloned().ok_or_else(|| {
                    anyhow!("director runtime for session {} not found", session_id)
                })?
            };
        let current_stop = self
            .get_session(session_id)
            .await
            .and_then(|session| session.current_stop)
            .ok_or_else(|| anyhow!("director session {} has no pending stop", session_id))?;
        let stop_seq = current_stop.stop_seq;
        if let Some(expected_stop_seq) = expected_stop_seq
            && expected_stop_seq != stop_seq
        {
            bail!(
                "director session {} is paused at stop_seq {}, not {}",
                session_id,
                stop_seq,
                expected_stop_seq
            );
        }
        let queued_plan = if target_branch_count.is_none() && target_probe_id.is_none() {
            self.take_queued_plan_for_current_ready_stop(session_id)
                .await
        } else {
            None
        };
        let (queued_target_branch_count, queued_target_probe_id) =
            queued_plan.unwrap_or((None, None));
        let target_branch_count = target_branch_count.or(queued_target_branch_count);
        let target_probe_id = target_probe_id.or(queued_target_probe_id);
        if let Some(target_branch_count) = target_branch_count
            && target_branch_count <= current_stop.branch_count
        {
            bail!(
                "director session {} is paused at branch_count {}, so target_branch_count must be greater than that",
                session_id,
                current_stop.branch_count
            );
        }

        crate::director_runner::send_resume(
            &runtime,
            stop_seq,
            target_branch_count,
            target_probe_id,
        )
        .await?;
        let session = self
            .transition_session(
                session_id,
                DirectorSessionState::Paused,
                DirectorSessionState::Running,
                DirectorEventKind::SessionResumed,
                EventDetails::none(),
            )
            .await?;
        self.append_control_replay_action(
            &session,
            DirectorReplayActionKind::Resume {
                from_state: DirectorSessionState::Paused,
                to_state: DirectorSessionState::Running,
                target_branch_count,
                target_probe_id,
            },
        )
        .await;
        self.events_changed.notify_waiters();

        self.write_response(stream, DirectorResponse::Session { session })
            .await
    }

    async fn handle_destroy_session(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
    ) -> Result<()> {
        {
            let session = self
                .get_session(session_id)
                .await
                .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
            if session.workspace != workspace {
                bail!(
                    "director session {} belongs to workspace {}, not {}",
                    session_id,
                    session.workspace,
                    workspace
                );
            }
        }

        let runtime = {
            let mut inner = self.inner.lock().await;
            inner.runtimes.remove(session_id)
        };
        if let Some(runtime) = runtime {
            let _ = crate::director_runner::send_shutdown(&runtime).await;
        }

        let destroyed_session = {
            let mut inner = self.inner.lock().await;
            let session = inner
                .sessions
                .get_mut(session_id)
                .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
            session.state = DirectorSessionState::Destroyed;
            session.current_stop = None;
            session.updated_at = Utc::now();
            let session = session.clone();
            Self::append_event_locked(
                &mut inner,
                &session,
                DirectorEventKind::SessionDestroyed,
                EventDetails::none(),
            );
            session
        };
        self.append_control_replay_action(&destroyed_session, DirectorReplayActionKind::Destroy)
            .await;
        self.events_changed.notify_waiters();
        self.persist_state().await;

        self.write_response(
            stream,
            DirectorResponse::SessionDestroyed {
                session_id: session_id.to_string(),
            },
        )
        .await
    }

    async fn handle_subscribe_events(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: Option<&str>,
        from_seq: Option<u64>,
    ) -> Result<()> {
        if let Some(session_id) = session_id {
            let session = self
                .get_session(session_id)
                .await
                .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
            if session.workspace != workspace {
                bail!(
                    "director session {} belongs to workspace {}, not {}",
                    session_id,
                    session.workspace,
                    workspace
                );
            }
        }
        let mut next_seq = from_seq.unwrap_or(1);
        let mut sent_subscribed = false;

        loop {
            let notified = self.events_changed.notified();
            let (events, current_next_seq) = {
                let inner = self.inner.lock().await;
                let events = inner
                    .events
                    .iter()
                    .filter(|event| event.seq >= next_seq)
                    .filter(|event| {
                        inner
                            .sessions
                            .get(&event.session_id)
                            .is_some_and(|session| session.workspace == workspace)
                    })
                    .filter(|event| session_id.map(|id| event.session_id == id).unwrap_or(true))
                    .cloned()
                    .collect::<Vec<_>>();
                (events, inner.next_seq)
            };

            if !sent_subscribed {
                self.write_response(
                    stream,
                    DirectorResponse::Subscribed {
                        next_seq: current_next_seq,
                    },
                )
                .await?;
                sent_subscribed = true;
            }

            if !events.is_empty() {
                for event in &events {
                    self.write_response(
                        stream,
                        DirectorResponse::Event {
                            event: event.clone(),
                        },
                    )
                    .await?;
                    next_seq = event.seq + 1;
                }
                continue;
            }

            notified.await;
        }
    }

    async fn handle_get_event_history(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: Option<&str>,
        from_seq: Option<u64>,
        limit: Option<usize>,
    ) -> Result<()> {
        if let Some(session_id) = session_id {
            let session = self
                .get_session(session_id)
                .await
                .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
            if session.workspace != workspace {
                bail!(
                    "director session {} belongs to workspace {}, not {}",
                    session_id,
                    session.workspace,
                    workspace
                );
            }
        }

        let mut events = {
            let inner = self.inner.lock().await;
            inner
                .events
                .iter()
                .filter(|event| event.seq >= from_seq.unwrap_or(1))
                .filter(|event| {
                    inner
                        .sessions
                        .get(&event.session_id)
                        .is_some_and(|session| session.workspace == workspace)
                })
                .filter(|event| session_id.map(|id| event.session_id == id).unwrap_or(true))
                .cloned()
                .collect::<Vec<_>>()
        };
        if let Some(limit) = limit
            && events.len() > limit
        {
            events = events[events.len() - limit..].to_vec();
        }

        self.write_response(stream, DirectorResponse::EventHistory { events })
            .await
    }

    async fn handle_get_registers(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        vcpu_id: u32,
    ) -> Result<()> {
        let session = self
            .get_session(session_id)
            .await
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                session.workspace,
                workspace
            );
        }
        if matches!(
            session.state,
            DirectorSessionState::Created
                | DirectorSessionState::Exited
                | DirectorSessionState::Destroyed
        ) {
            bail!(
                "director session {} is {:?}; register read requires a live or paused runtime",
                session_id,
                session.state
            );
        }

        let output = tokio::process::Command::new("bhyvectl")
            .arg(format!("--vm={}", session.vm_id))
            .arg(format!("--cpu={}", vcpu_id))
            .arg("--get-rip")
            .arg("--get-rsp")
            .arg("--get-rax")
            .arg("--get-rbx")
            .arg("--get-rcx")
            .arg("--get-rdx")
            .arg("--get-rsi")
            .arg("--get-rdi")
            .arg("--get-rbp")
            .arg("--get-r8")
            .arg("--get-r9")
            .arg("--get-r10")
            .arg("--get-r11")
            .arg("--get-r12")
            .arg("--get-r13")
            .arg("--get-r14")
            .arg("--get-r15")
            .arg("--get-rflags")
            .output()
            .await
            .with_context(|| format!("running bhyvectl for session {}", session_id))?;

        if !output.status.success() {
            bail!(
                "bhyvectl failed for session {}: {}",
                session_id,
                String::from_utf8_lossy(&output.stderr)
            );
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut registers = dhv_common::director::DirectorRegisters {
            session_id: session_id.to_string(),
            vm_id: session.vm_id,
            vcpu_id,
            rip: None,
            rsp: None,
            rax: None,
            rbx: None,
            rcx: None,
            rdx: None,
            rsi: None,
            rdi: None,
            rbp: None,
            r8: None,
            r9: None,
            r10: None,
            r11: None,
            r12: None,
            r13: None,
            r14: None,
            r15: None,
            rflags: None,
        };

        for line in stdout.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() != 2 {
                continue;
            }
            let name = parts[0].trim_end_matches(&format!("[{}]", vcpu_id));
            let value = u64::from_str_radix(parts[1].trim_start_matches("0x"), 16).ok();
            match name {
                "rip" => registers.rip = value,
                "rsp" => registers.rsp = value,
                "rax" => registers.rax = value,
                "rbx" => registers.rbx = value,
                "rcx" => registers.rcx = value,
                "rdx" => registers.rdx = value,
                "rsi" => registers.rsi = value,
                "rdi" => registers.rdi = value,
                "rbp" => registers.rbp = value,
                "r8" => registers.r8 = value,
                "r9" => registers.r9 = value,
                "r10" => registers.r10 = value,
                "r11" => registers.r11 = value,
                "r12" => registers.r12 = value,
                "r13" => registers.r13 = value,
                "r14" => registers.r14 = value,
                "r15" => registers.r15 = value,
                "rflags" => registers.rflags = value,
                _ => {}
            }
        }

        self.write_response(stream, DirectorResponse::Registers { registers })
            .await
    }

    async fn handle_read_memory(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        gpa: u64,
        len: usize,
    ) -> Result<()> {
        let session = self
            .get_session(session_id)
            .await
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                session.workspace,
                workspace
            );
        }
        if matches!(
            session.state,
            DirectorSessionState::Created
                | DirectorSessionState::Exited
                | DirectorSessionState::Destroyed
        ) {
            bail!(
                "director session {} is {:?}; memory read requires a live or paused runtime",
                session_id,
                session.state
            );
        }
        if len > 4096 {
            bail!("memory read length {} exceeds maximum of 4096 bytes", len);
        }

        let data = tokio::task::spawn_blocking({
            let vm_id = session.vm_id.clone();
            move || {
                let mut vm = crate::vmmapi::VmHandle::open(&vm_id)?;
                vm.read_gpa(gpa, len)
            }
        })
        .await
        .map_err(|e| anyhow!("memory read task failed: {}", e))?
        .with_context(|| format!("reading memory from session {}", session_id))?;

        self.write_response(stream, DirectorResponse::Memory { data })
            .await
    }

    async fn handle_write_memory(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        gpa: u64,
        data: Vec<u8>,
    ) -> Result<()> {
        let session = self
            .get_session(session_id)
            .await
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                session.workspace,
                workspace
            );
        }
        if matches!(
            session.state,
            DirectorSessionState::Created
                | DirectorSessionState::Exited
                | DirectorSessionState::Destroyed
        ) {
            bail!(
                "director session {} is {:?}; memory write requires a live or paused runtime",
                session_id,
                session.state
            );
        }
        if data.len() > 4096 {
            bail!(
                "memory write length {} exceeds maximum of 4096 bytes",
                data.len()
            );
        }

        tokio::task::spawn_blocking({
            let vm_id = session.vm_id.clone();
            move || {
                let mut vm = crate::vmmapi::VmHandle::open(&vm_id)?;
                vm.write_gpa(gpa, &data)
            }
        })
        .await
        .map_err(|e| anyhow!("memory write task failed: {}", e))?
        .with_context(|| format!("writing memory to session {}", session_id))?;

        self.write_response(stream, DirectorResponse::Ok).await
    }

    async fn handle_write_registers(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        registers: Vec<(String, u64)>,
    ) -> Result<()> {
        let session = self
            .get_session(session_id)
            .await
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                session.workspace,
                workspace
            );
        }
        if matches!(
            session.state,
            DirectorSessionState::Created
                | DirectorSessionState::Exited
                | DirectorSessionState::Destroyed
        ) {
            bail!(
                "director session {} is {:?}; register write requires a live or paused runtime",
                session_id,
                session.state
            );
        }

        let vm_id = session.vm_id.clone();
        tokio::task::spawn_blocking(move || {
            let mut cmd = std::process::Command::new("bhyvectl");
            cmd.arg(format!("--vm={}", vm_id));
            for (name, value) in &registers {
                cmd.arg(format!("--set-{}={}", name.to_lowercase(), value));
            }
            let output = cmd.output()?;
            if !output.status.success() {
                anyhow::bail!(
                    "bhyvectl set-register failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            Ok(())
        })
        .await
        .map_err(|e| anyhow!("register write task failed: {}", e))?
        .with_context(|| format!("writing registers to session {}", session_id))?;

        self.write_response(stream, DirectorResponse::Ok).await
    }

    async fn handle_set_log_patterns(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        log_stop_pattern: Option<String>,
        heuristic_ready_pattern: Option<String>,
    ) -> Result<()> {
        let mut inner = self.inner.lock().await;
        let session = inner
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                session.workspace,
                workspace
            );
        }
        if session.state == DirectorSessionState::Destroyed {
            bail!("director session {} not found", session_id);
        }
        if log_stop_pattern.is_some() {
            session.log_stop_pattern = log_stop_pattern;
        }
        if heuristic_ready_pattern.is_some() {
            session.heuristic_ready_pattern = heuristic_ready_pattern;
        }
        session.updated_at = Utc::now();
        drop(inner);
        self.persist_state().await;
        self.write_response(stream, DirectorResponse::Ok).await
    }

    async fn handle_get_session_logs(
        &self,
        stream: &mut UnixStream,
        workspace: &str,
        session_id: &str,
        tail_lines: Option<usize>,
    ) -> Result<()> {
        let session = self
            .get_session(session_id)
            .await
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;
        if session.workspace != workspace {
            bail!(
                "director session {} belongs to workspace {}, not {}",
                session_id,
                session.workspace,
                workspace
            );
        }

        let job_dir = crate::runner::job_dir(&format!("director-{}", session_id));
        let stdout_path = format!("{}/bhyve.stdout.log", job_dir);
        let stderr_path = format!("{}/bhyve.stderr.log", job_dir);

        let read_file = |path: &str, tail: Option<usize>| -> String {
            match std::fs::read_to_string(path) {
                Ok(content) => {
                    if let Some(tail) = tail {
                        let lines: Vec<&str> = content.lines().collect();
                        if lines.len() > tail {
                            lines[lines.len() - tail..].join("\n")
                        } else {
                            content
                        }
                    } else {
                        content
                    }
                }
                Err(_) => String::new(),
            }
        };

        let stdout = read_file(&stdout_path, tail_lines);
        let stderr = read_file(&stderr_path, tail_lines);

        self.write_response(
            stream,
            DirectorResponse::SessionLogs {
                logs: dhv_common::director::DirectorSessionLogs {
                    session_id: session_id.to_string(),
                    vm_id: session.vm_id,
                    stdout,
                    stderr,
                },
            },
        )
        .await
    }

    pub async fn get_session(&self, session_id: &str) -> Option<DirectorSession> {
        let inner = self.inner.lock().await;
        inner.sessions.get(session_id).cloned()
    }

    async fn transition_session(
        &self,
        session_id: &str,
        from: DirectorSessionState,
        to: DirectorSessionState,
        event_kind: DirectorEventKind,
        details: EventDetails,
    ) -> Result<DirectorSession> {
        let mut inner = self.inner.lock().await;
        let session = inner
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| anyhow!("director session {} not found", session_id))?;

        if session.state != from {
            bail!(
                "director session {} is {:?}; expected {:?}",
                session_id,
                session.state,
                from
            );
        }

        session.state = to;
        if !matches!(to, DirectorSessionState::Paused) {
            session.current_stop = None;
        }
        session.updated_at = Utc::now();
        let session = session.clone();
        Self::append_event_locked(&mut inner, &session, event_kind, details);
        Ok(session)
    }

    async fn latest_snapshot_stop(&self, session_id: &str) -> Option<DirectorSnapshotStop> {
        let inner = self.inner.lock().await;
        inner.events.iter().rev().find_map(|event| {
            if event.session_id != session_id {
                return None;
            }

            let kind = match event.kind {
                DirectorEventKind::Ready => DirectorEventKind::Ready,
                DirectorEventKind::Stopped => DirectorEventKind::Stopped,
                _ => return None,
            };

            Some(DirectorSnapshotStop {
                kind,
                stop_seq: event.stop_seq?,
                branch_count: event.branch_count?,
                vtime_ns: event.vtime_ns?,
                probe_id: event.probe_id?,
                probe_arg0: event.probe_arg0,
                vcpu_id: event.vcpu_id,
                probe_arg1: event.probe_arg1,
                probe_arg2: event.probe_arg2,
            })
        })
    }

    async fn latest_execution_node_id(&self, session_id: &str) -> Option<String> {
        let inner = self.inner.lock().await;
        inner
            .sessions
            .get(session_id)
            .and_then(|session| session.execution_node_id.clone())
    }

    async fn append_control_replay_action(
        &self,
        session: &DirectorSession,
        kind: DirectorReplayActionKind,
    ) {
        let Some(parent_replay_action_id) = session.replay_action_id.clone() else {
            return;
        };

        let replay_action_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let action = DirectorReplayAction {
            replay_action_id: replay_action_id.clone(),
            workspace: session.workspace.clone(),
            session_id: session.session_id.clone(),
            parent_replay_action_id: Some(parent_replay_action_id),
            execution_node_id: session.execution_node_id.clone(),
            at: Utc::now(),
            kind,
        };

        let mut inner = self.inner.lock().await;
        inner
            .replay_actions
            .insert(replay_action_id.clone(), action);
        if let Some(stored) = inner.sessions.get_mut(&session.session_id) {
            stored.replay_action_id = Some(replay_action_id);
            stored.updated_at = Utc::now();
        }
    }

    pub async fn runtime_stopped(
        &self,
        session_id: &str,
        kind: DirectorEventKind,
        stop_seq: u64,
        branch_count: u64,
        vtime_ns: u64,
        probe_id: u64,
        probe_arg0: u64,
        probe_arg1: u64,
        probe_arg2: u64,
    ) {
        {
            let mut inner = self.inner.lock().await;
            let pause_requested = inner.pause_requests.remove(session_id);
            if let Some(session) = inner.sessions.get_mut(session_id) {
                if session.state == DirectorSessionState::Destroyed {
                    return;
                }
                let now = Utc::now();
                let node_id = Uuid::new_v4().simple().to_string()[..12].to_string();
                let mut pause_action = None;
                let mut paused_session_event = None;
                if pause_requested {
                    let pause_replay_action_id =
                        Uuid::new_v4().simple().to_string()[..12].to_string();
                    pause_action = Some(DirectorReplayAction {
                        replay_action_id: pause_replay_action_id.clone(),
                        workspace: session.workspace.clone(),
                        session_id: session.session_id.clone(),
                        parent_replay_action_id: session.replay_action_id.clone(),
                        execution_node_id: session.execution_node_id.clone(),
                        at: now,
                        kind: DirectorReplayActionKind::Pause {
                            from_state: DirectorSessionState::Running,
                            to_state: DirectorSessionState::Paused,
                        },
                    });
                    session.replay_action_id = Some(pause_replay_action_id);
                    paused_session_event = Some(session.clone());
                }
                let replay_action_id = Uuid::new_v4().simple().to_string()[..12].to_string();
                let parent_execution_node_id = session
                    .execution_node_id
                    .clone()
                    .or_else(|| session.parent_execution_node_id.clone());
                let parent_replay_action_id = session.replay_action_id.clone();
                let workspace = session.workspace.clone();
                let session_id = session.session_id.clone();
                let vm_id = session.vm_id.clone();
                let vcpu_id = session.vcpu_id;
                let current_stop = DirectorSnapshotStop {
                    kind,
                    stop_seq,
                    branch_count,
                    vtime_ns,
                    probe_id,
                    probe_arg0: Some(probe_arg0),
                    vcpu_id,
                    probe_arg1: Some(probe_arg1),
                    probe_arg2: Some(probe_arg2),
                };
                session.execution_node_id = Some(node_id.clone());
                session.current_stop = Some(current_stop.clone());
                session.replay_action_id = Some(replay_action_id.clone());
                session.state = DirectorSessionState::Paused;
                session.updated_at = now;
                let session = session.clone();
                let stop_action = DirectorReplayAction {
                    replay_action_id: replay_action_id.clone(),
                    workspace: session.workspace.clone(),
                    session_id: session.session_id.clone(),
                    parent_replay_action_id,
                    execution_node_id: Some(node_id.clone()),
                    at: now,
                    kind: DirectorReplayActionKind::Stop {
                        stop_kind: kind,
                        stop_seq,
                        branch_count,
                        vtime_ns,
                        probe_id,
                        probe_arg0: Some(probe_arg0),
                        vcpu_id,
                        probe_arg1: Some(probe_arg1),
                        probe_arg2: Some(probe_arg2),
                    },
                };
                let node = DirectorExecutionNode {
                    execution_node_id: node_id.clone(),
                    workspace,
                    session_id,
                    parent_execution_node_id,
                    snapshot_id: None,
                    replay_action_id: Some(replay_action_id.clone()),
                    vm_id,
                    vcpu_id,
                    kind,
                    stop_seq,
                    branch_count,
                    vtime_ns,
                    probe_id,
                    probe_arg0: Some(probe_arg0),
                    probe_arg1: Some(probe_arg1),
                    probe_arg2: Some(probe_arg2),
                    created_at: now,
                };
                if let Some(action) = pause_action {
                    inner
                        .replay_actions
                        .insert(action.replay_action_id.clone(), action);
                }
                if let Some(paused_session) = paused_session_event {
                    Self::append_event_locked(
                        &mut inner,
                        &paused_session,
                        DirectorEventKind::SessionPaused,
                        EventDetails::none(),
                    );
                }
                inner.execution_nodes.insert(node_id.clone(), node);
                inner
                    .replay_actions
                    .insert(replay_action_id.clone(), stop_action);
                Self::append_event_locked(
                    &mut inner,
                    &session,
                    kind,
                    EventDetails {
                        stop_seq: Some(stop_seq),
                        branch_count: Some(branch_count),
                        vtime_ns: Some(vtime_ns),
                        probe_id: Some(probe_id),
                        probe_arg0: Some(probe_arg0),
                        probe_arg1: Some(probe_arg1),
                        probe_arg2: Some(probe_arg2),
                    },
                );
            }
        }
        self.events_changed.notify_waiters();
        self.persist_state().await;

        if matches!(kind, DirectorEventKind::Ready) {
            let (workspace, policy) = self
                .get_session(session_id)
                .await
                .map(|session| (session.workspace, session.policy.snapshot_policy))
                .unwrap_or_else(|| (String::new(), SnapshotPolicy::ManualOnly));
            if matches!(policy, SnapshotPolicy::OnNamedState) {
                if let Err(err) = self
                    .create_snapshot_for_session(&workspace, session_id, Some("ready".to_string()))
                    .await
                {
                    tracing::warn!(
                        "director session {} failed to auto-snapshot named state: {}",
                        session_id,
                        err
                    );
                }
            }
        }
    }

    pub async fn take_resume_at_ready_plan(
        &self,
        session_id: &str,
    ) -> Option<(Option<u64>, Option<u64>)> {
        let mut inner = self.inner.lock().await;
        let Some(session) = inner.sessions.get_mut(session_id) else {
            return None;
        };
        if !session.queued_resume_at_ready {
            return None;
        }
        session.queued_resume_at_ready = false;
        let target_branch_count = session.queued_resume_target_branch_count.take();
        let target_probe_id = session.queued_resume_target_probe_id.take();
        session.updated_at = Utc::now();
        Some((target_branch_count, target_probe_id))
    }

    async fn take_queued_plan_for_current_ready_stop(
        &self,
        session_id: &str,
    ) -> Option<(Option<u64>, Option<u64>)> {
        let mut inner = self.inner.lock().await;
        let Some(session) = inner.sessions.get_mut(session_id) else {
            return None;
        };
        if session.state != DirectorSessionState::Paused || !session.queued_resume_at_ready {
            return None;
        }
        let Some(current_stop) = &session.current_stop else {
            return None;
        };
        if current_stop.kind != DirectorEventKind::Ready {
            return None;
        }
        session.queued_resume_at_ready = false;
        let target_branch_count = session.queued_resume_target_branch_count.take();
        let target_probe_id = session.queued_resume_target_probe_id.take();
        session.updated_at = Utc::now();
        Some((target_branch_count, target_probe_id))
    }

    pub async fn runtime_resumed(
        &self,
        session_id: &str,
        target_branch_count: Option<u64>,
        target_probe_id: Option<u64>,
    ) {
        let resumed = self
            .transition_session(
                session_id,
                DirectorSessionState::Paused,
                DirectorSessionState::Running,
                DirectorEventKind::SessionResumed,
                EventDetails::none(),
            )
            .await;
        if let Ok(session) = resumed {
            self.append_control_replay_action(
                &session,
                DirectorReplayActionKind::Resume {
                    from_state: DirectorSessionState::Paused,
                    to_state: DirectorSessionState::Running,
                    target_branch_count,
                    target_probe_id,
                },
            )
            .await;
        }
        self.events_changed.notify_waiters();
        self.persist_state().await;
    }

    pub async fn runtime_exited(&self, session_id: &str) {
        {
            let mut inner = self.inner.lock().await;
            inner.pause_requests.remove(session_id);
            inner.runtimes.remove(session_id);
            if let Some(session) = inner.sessions.get_mut(session_id) {
                if session.state == DirectorSessionState::Destroyed {
                    return;
                }
                session.state = DirectorSessionState::Exited;
                session.current_stop = None;
                session.updated_at = Utc::now();
                let session = session.clone();
                Self::append_event_locked(
                    &mut inner,
                    &session,
                    DirectorEventKind::SessionExited,
                    EventDetails::none(),
                );
            }
        }
        self.events_changed.notify_waiters();
        self.persist_state().await;
    }

    async fn write_response(
        &self,
        stream: &mut UnixStream,
        response: DirectorResponse,
    ) -> Result<()> {
        write_message(stream, &ServerMessage::DirectorResponse { response }).await
    }

    fn append_event_locked(
        inner: &mut DirectorState,
        session: &DirectorSession,
        kind: DirectorEventKind,
        details: EventDetails,
    ) {
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.events.push(DirectorEvent {
            seq,
            at: Utc::now(),
            session_id: session.session_id.clone(),
            vm_id: session.vm_id.clone(),
            vcpu_id: session.vcpu_id,
            kind,
            state: session.state,
            stop_seq: details.stop_seq,
            branch_count: details.branch_count,
            vtime_ns: details.vtime_ns,
            probe_id: details.probe_id,
            probe_arg0: details.probe_arg0,
            probe_arg1: details.probe_arg1,
            probe_arg2: details.probe_arg2,
        });
    }

    async fn list_artifacts(&self, workspace: Option<&str>) -> Result<Vec<DirectorArtifact>> {
        let base_path = Path::new(&self.config.server.base_path);
        let workspaces: Vec<String> = match workspace {
            Some(workspace) => vec![workspace.to_string()],
            None => {
                let mut workspaces = Vec::new();
                for entry in std::fs::read_dir(base_path)
                    .with_context(|| format!("reading workspace root {}", base_path.display()))?
                {
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(_) => continue,
                    };
                    let file_type = match entry.file_type() {
                        Ok(file_type) => file_type,
                        Err(_) => continue,
                    };
                    if file_type.is_dir() {
                        workspaces.push(entry.file_name().to_string_lossy().into_owned());
                    }
                }
                workspaces
            }
        };

        let mut artifacts = Vec::new();
        for workspace in workspaces {
            if let Some(artifact) = self.load_workspace_artifact(&workspace).await? {
                artifacts.push(artifact);
            }
            artifacts.extend(self.list_registered_artifacts(&workspace).await?);
        }
        Ok(artifacts)
    }

    pub async fn get_artifact(&self, artifact_id: &str) -> Result<Option<DirectorArtifact>> {
        let (workspace, name) = artifact_id.split_once(':').ok_or_else(|| {
            anyhow!(
                "invalid director artifact id {}; expected <workspace>:<name>",
                artifact_id
            )
        })?;
        if name != "images" {
            return self.load_registered_artifact(workspace, name).await;
        }
        self.load_workspace_artifact(workspace).await
    }

    pub async fn get_snapshot(&self, snapshot_id: &str) -> Result<Option<DirectorSnapshot>> {
        let inner = self.inner.lock().await;
        Ok(inner.snapshots.get(snapshot_id).cloned())
    }

    async fn register_artifact(
        &self,
        workspace: &str,
        artifact_name: &str,
    ) -> Result<DirectorArtifact> {
        let artifact_dir = self.artifact_dir(workspace, artifact_name);
        if !artifact_dir.is_dir() {
            bail!(
                "director artifact upload directory not found: {}",
                artifact_dir.display()
            );
        }

        let artifact = self
            .build_artifact_from_dir(workspace, artifact_name, &artifact_dir)
            .await?
            .ok_or_else(|| {
                anyhow!(
                    "director artifact {}:{} is incomplete",
                    workspace,
                    artifact_name
                )
            })?;

        let manifest_path = artifact_dir.join("manifest.json");
        let data = serde_json::to_vec_pretty(&json!({
            "artifact_id": artifact.artifact_id,
            "workspace": artifact.workspace,
            "artifact_name": artifact.artifact_name,
            "guest_mode": artifact.guest_mode,
            "kernel": artifact.kernel,
            "initramfs": artifact.initramfs,
            "base_image": artifact.base_image,
            "test_image": artifact.test_image,
            "created_at": artifact.created_at,
        }))?;
        std::fs::write(&manifest_path, data)
            .with_context(|| format!("writing artifact manifest {}", manifest_path.display()))?;

        Ok(artifact)
    }

    async fn load_workspace_artifact(&self, workspace: &str) -> Result<Option<DirectorArtifact>> {
        let workspace_path =
            PathBuf::from(format!("{}/{}", self.config.server.base_path, workspace));
        if !workspace_path.is_dir() {
            return Ok(None);
        }

        let images_path = workspace_path.join("build/images");
        if !images_path.is_dir() {
            return Ok(None);
        }

        let workspace_cfg_path = workspace_path.join("src/.dhv.toml");
        let workspace_cfg = Config::load(&workspace_cfg_path).ok();
        let test_cfg = workspace_cfg
            .as_ref()
            .map(|c| &c.test)
            .unwrap_or(&self.config.test);

        self.build_artifact(workspace, "images", &images_path, test_cfg.mode.clone())
            .await
    }

    async fn list_registered_artifacts(&self, workspace: &str) -> Result<Vec<DirectorArtifact>> {
        let root = self.registered_artifacts_root(workspace);
        if !root.is_dir() {
            return Ok(Vec::new());
        }

        let mut artifacts = Vec::new();
        for entry in std::fs::read_dir(&root)
            .with_context(|| format!("reading director artifact root {}", root.display()))?
        {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            if !file_type.is_dir() {
                continue;
            }
            let artifact_name = entry.file_name().to_string_lossy().into_owned();
            if artifact_name == "images" {
                continue;
            }
            if let Some(artifact) = self
                .load_registered_artifact(workspace, &artifact_name)
                .await?
            {
                artifacts.push(artifact);
            }
        }

        Ok(artifacts)
    }

    async fn load_registered_artifact(
        &self,
        workspace: &str,
        artifact_name: &str,
    ) -> Result<Option<DirectorArtifact>> {
        validate_artifact_name(artifact_name)?;
        let artifact_dir = self.artifact_dir(workspace, artifact_name);
        if !artifact_dir.is_dir() {
            return Ok(None);
        }

        self.build_artifact_from_dir(workspace, artifact_name, &artifact_dir)
            .await
    }

    async fn build_artifact_from_dir(
        &self,
        workspace: &str,
        artifact_name: &str,
        artifact_dir: &Path,
    ) -> Result<Option<DirectorArtifact>> {
        let workspace_cfg_path = PathBuf::from(format!(
            "{}/{}/src/.dhv.toml",
            self.config.server.base_path, workspace
        ));
        let workspace_cfg = Config::load(&workspace_cfg_path).ok();
        let guest_mode = workspace_cfg
            .as_ref()
            .map(|c| c.test.mode.clone())
            .unwrap_or_else(|| self.config.test.mode.clone());

        self.build_artifact(workspace, artifact_name, artifact_dir, guest_mode)
            .await
    }

    async fn build_artifact(
        &self,
        workspace: &str,
        artifact_name: &str,
        artifact_dir: &Path,
        guest_mode: GuestMode,
    ) -> Result<Option<DirectorArtifact>> {
        let kernel = artifact_dir.join("vmlinuz-dhyve");
        if !kernel.is_file() {
            return Ok(None);
        }

        let initramfs = artifact_dir.join("initramfs-dhyve");
        let base_image = artifact_dir.join("alpine-base.xfs.img");
        let test_image = artifact_dir.join("test-layer.xfs.img");
        let created_at = std::fs::metadata(&kernel)
            .with_context(|| format!("reading metadata for {}", kernel.display()))?
            .modified()
            .with_context(|| format!("reading mtime for {}", kernel.display()))?
            .into();

        if guest_mode == GuestMode::Alpine && !base_image.is_file() {
            return Ok(None);
        }

        Ok(Some(DirectorArtifact {
            artifact_id: format!("{}:{}", workspace, artifact_name),
            workspace: workspace.to_string(),
            artifact_name: artifact_name.to_string(),
            guest_mode,
            kernel: kernel.display().to_string(),
            initramfs: initramfs.is_file().then(|| initramfs.display().to_string()),
            base_image: base_image
                .is_file()
                .then(|| base_image.display().to_string()),
            test_image: test_image
                .is_file()
                .then(|| test_image.display().to_string()),
            created_at,
        }))
    }

    fn registered_artifacts_root(&self, workspace: &str) -> PathBuf {
        PathBuf::from(format!(
            "{}/{}/build/director-artifacts",
            self.config.server.base_path, workspace
        ))
    }

    fn artifact_dir(&self, workspace: &str, artifact_name: &str) -> PathBuf {
        self.registered_artifacts_root(workspace)
            .join(artifact_name)
    }
}

fn load_persisted_state(config: &Config) -> Result<DirectorState> {
    let path = director_state_path(config);
    if !path.is_file() {
        return Ok(DirectorState {
            sessions: HashMap::new(),
            runtimes: HashMap::new(),
            starting_sessions: HashSet::new(),
            pause_requests: HashSet::new(),
            snapshots: HashMap::new(),
            execution_nodes: HashMap::new(),
            replay_actions: HashMap::new(),
            events: Vec::new(),
            next_seq: 1,
        });
    }

    let data = fs::read_to_string(&path)
        .with_context(|| format!("reading director state {}", path.display()))?;
    let persisted: PersistedDirectorState = serde_json::from_str(&data)
        .with_context(|| format!("parsing director state {}", path.display()))?;

    let mut sessions = persisted
        .sessions
        .into_iter()
        .map(|mut session| {
            if session.state != DirectorSessionState::Paused {
                session.current_stop = None;
            }
            session
        })
        .map(|session| (session.session_id.clone(), session))
        .collect::<HashMap<_, _>>();
    let mut snapshots = persisted
        .snapshots
        .into_iter()
        .map(|snapshot| (snapshot.snapshot_id.clone(), snapshot))
        .collect::<HashMap<_, _>>();
    let mut execution_nodes = persisted
        .execution_nodes
        .into_iter()
        .map(|node| (node.execution_node_id.clone(), node))
        .collect::<HashMap<_, _>>();
    let mut replay_actions = persisted
        .replay_actions
        .into_iter()
        .map(|action| (action.replay_action_id.clone(), action))
        .collect::<HashMap<_, _>>();

    if replay_actions.is_empty() {
        migrate_replay_history(
            &mut sessions,
            &mut snapshots,
            &mut execution_nodes,
            &mut replay_actions,
        );
    }
    normalize_execution_node_snapshot_links(&snapshots, &mut execution_nodes);
    normalize_snapshot_session_ancestry(
        &mut sessions,
        &snapshots,
        &mut execution_nodes,
        &mut replay_actions,
    );
    migrate_destroyed_sessions(&mut sessions, &persisted.events, &replay_actions);

    Ok(DirectorState {
        sessions,
        runtimes: HashMap::new(),
        starting_sessions: HashSet::new(),
        pause_requests: HashSet::new(),
        snapshots,
        execution_nodes,
        replay_actions,
        events: persisted.events,
        next_seq: persisted.next_seq.max(1),
    })
}

fn migrate_destroyed_sessions(
    sessions: &mut HashMap<String, DirectorSession>,
    events: &[DirectorEvent],
    replay_actions: &HashMap<String, DirectorReplayAction>,
) {
    let destroyed_session_ids = events
        .iter()
        .filter(|event| event.kind == DirectorEventKind::SessionDestroyed)
        .map(|event| event.session_id.as_str())
        .chain(replay_actions.values().filter_map(|action| {
            matches!(action.kind, DirectorReplayActionKind::Destroy)
                .then_some(action.session_id.as_str())
        }))
        .collect::<HashSet<_>>();

    for session_id in destroyed_session_ids {
        if let Some(session) = sessions.get_mut(session_id)
            && session.state == DirectorSessionState::Exited
        {
            session.state = DirectorSessionState::Destroyed;
            session.current_stop = None;
        }
    }
}

fn normalize_execution_node_snapshot_links(
    snapshots: &HashMap<String, DirectorSnapshot>,
    execution_nodes: &mut HashMap<String, DirectorExecutionNode>,
) {
    let mut node_ids = execution_nodes.keys().cloned().collect::<Vec<_>>();
    node_ids.sort();

    for node_id in node_ids {
        let fallback_snapshot_id = snapshots
            .values()
            .filter(|snapshot| snapshot.execution_node_id.as_deref() == Some(node_id.as_str()))
            .max_by(|a, b| {
                a.created_at
                    .cmp(&b.created_at)
                    .then(a.snapshot_id.cmp(&b.snapshot_id))
            })
            .map(|snapshot| snapshot.snapshot_id.clone());
        if let Some(node) = execution_nodes.get_mut(&node_id)
            && node.snapshot_id.is_none()
        {
            node.snapshot_id = fallback_snapshot_id;
        }
    }
}

fn migrate_replay_history(
    sessions: &mut HashMap<String, DirectorSession>,
    snapshots: &mut HashMap<String, DirectorSnapshot>,
    execution_nodes: &mut HashMap<String, DirectorExecutionNode>,
    replay_actions: &mut HashMap<String, DirectorReplayAction>,
) {
    let mut node_ids = execution_nodes.keys().cloned().collect::<Vec<_>>();
    node_ids.sort();

    for node_id in node_ids {
        let (
            session_id,
            workspace,
            created_at,
            parent_execution_node_id,
            kind,
            stop_seq,
            branch_count,
            vtime_ns,
            probe_id,
            probe_arg0,
            vcpu_id,
            existing_replay_action_id,
        ) = {
            let node = execution_nodes
                .get(&node_id)
                .expect("node id from map keys");
            (
                node.session_id.clone(),
                node.workspace.clone(),
                node.created_at,
                node.parent_execution_node_id.clone(),
                node.kind,
                node.stop_seq,
                node.branch_count,
                node.vtime_ns,
                node.probe_id,
                node.probe_arg0,
                node.vcpu_id,
                node.replay_action_id.clone(),
            )
        };
        if existing_replay_action_id.is_some() {
            continue;
        }

        let parent_replay_action_id = parent_execution_node_id.as_deref().and_then(|parent_id| {
            execution_nodes
                .get(parent_id)
                .and_then(|node| node.replay_action_id.clone())
        });
        let replay_action_id = format!("stop-{}", node_id);
        replay_actions.insert(
            replay_action_id.clone(),
            DirectorReplayAction {
                replay_action_id: replay_action_id.clone(),
                workspace,
                session_id: session_id.clone(),
                parent_replay_action_id,
                execution_node_id: Some(node_id.clone()),
                at: created_at,
                kind: DirectorReplayActionKind::Stop {
                    stop_kind: kind,
                    stop_seq,
                    branch_count,
                    vtime_ns,
                    probe_id,
                    probe_arg0,
                    vcpu_id,
                    probe_arg1: None,
                    probe_arg2: None,
                },
            },
        );

        if let Some(node) = execution_nodes.get_mut(&node_id) {
            node.replay_action_id = Some(replay_action_id.clone());
        }
        if let Some(session) = sessions.get_mut(&session_id)
            && session.execution_node_id.as_deref() == Some(node_id.as_str())
            && session.replay_action_id.is_none()
        {
            session.replay_action_id = Some(replay_action_id.clone());
        }
        for snapshot in snapshots.values_mut() {
            if snapshot.execution_node_id.as_deref() == Some(node_id.as_str())
                && snapshot.replay_action_id.is_none()
            {
                snapshot.replay_action_id = Some(replay_action_id.clone());
            }
        }
    }

    let mut session_ids = sessions.keys().cloned().collect::<Vec<_>>();
    session_ids.sort();
    for session_id in session_ids {
        let Some(session) = sessions.get(&session_id).cloned() else {
            continue;
        };
        if session.replay_action_id.is_some() {
            continue;
        }

        let (parent_replay_action_id, kind) = match &session.source {
            DirectorSessionSource::Artifact { artifact_id } => (
                None,
                DirectorReplayActionKind::CreateFromArtifact {
                    artifact_id: artifact_id.clone(),
                },
            ),
            DirectorSessionSource::Snapshot { snapshot_id } => {
                let snapshot = snapshots.get(snapshot_id);
                let parent_replay_action_id =
                    snapshot.and_then(|snapshot| snapshot.replay_action_id.clone());
                let source_execution_node_id =
                    snapshot.and_then(|snapshot| snapshot.execution_node_id.clone());
                let kind = if session.parent_execution_node_id.is_some() {
                    DirectorReplayActionKind::ForkFromSnapshot {
                        snapshot_id: snapshot_id.clone(),
                        parent_execution_node_id: session.parent_execution_node_id.clone(),
                    }
                } else {
                    DirectorReplayActionKind::CreateFromSnapshot {
                        snapshot_id: snapshot_id.clone(),
                        source_execution_node_id,
                    }
                };
                (parent_replay_action_id, kind)
            }
        };

        let replay_action_id = format!("session-{}", session.session_id);
        replay_actions.insert(
            replay_action_id.clone(),
            DirectorReplayAction {
                replay_action_id: replay_action_id.clone(),
                workspace: session.workspace.clone(),
                session_id: session.session_id.clone(),
                parent_replay_action_id,
                execution_node_id: None,
                at: session.created_at,
                kind,
            },
        );
        if let Some(stored) = sessions.get_mut(&session.session_id) {
            stored.replay_action_id = Some(replay_action_id);
        }
    }
}

fn normalize_snapshot_session_ancestry(
    sessions: &mut HashMap<String, DirectorSession>,
    snapshots: &HashMap<String, DirectorSnapshot>,
    execution_nodes: &mut HashMap<String, DirectorExecutionNode>,
    replay_actions: &mut HashMap<String, DirectorReplayAction>,
) {
    let mut session_ids = sessions.keys().cloned().collect::<Vec<_>>();
    session_ids.sort();

    for session_id in session_ids {
        let Some(session) = sessions.get(&session_id).cloned() else {
            continue;
        };
        let DirectorSessionSource::Snapshot { snapshot_id } = &session.source else {
            continue;
        };
        let Some(snapshot) = snapshots.get(snapshot_id) else {
            continue;
        };

        if let Some(stored) = sessions.get_mut(&session_id)
            && stored.parent_execution_node_id.is_none()
        {
            stored.parent_execution_node_id = snapshot.execution_node_id.clone();
        }

        if let Some(node_id) = session.execution_node_id.as_deref()
            && let Some(node) = execution_nodes.get_mut(node_id)
            && node.parent_execution_node_id.is_none()
        {
            node.parent_execution_node_id = snapshot.execution_node_id.clone();
        }

        let Some(replay_action_id) = &session.replay_action_id else {
            continue;
        };
        let Some(action) = replay_actions.get_mut(replay_action_id) else {
            continue;
        };

        if action.parent_replay_action_id.is_none() {
            action.parent_replay_action_id = snapshot.replay_action_id.clone();
        }

        match &mut action.kind {
            DirectorReplayActionKind::CreateFromSnapshot {
                source_execution_node_id,
                ..
            } => {
                if source_execution_node_id.is_none() {
                    *source_execution_node_id = snapshot.execution_node_id.clone();
                }
            }
            DirectorReplayActionKind::ForkFromSnapshot {
                parent_execution_node_id,
                ..
            } => {
                if parent_execution_node_id.is_none() {
                    *parent_execution_node_id = snapshot.execution_node_id.clone();
                }
            }
            _ => {}
        }
    }
}

fn write_persisted_state(config: &Config, state: &PersistedDirectorState) -> Result<()> {
    let path = director_state_path(config);
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("director state path has no parent: {}", path.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("creating director state dir {}", parent.display()))?;
    let data = serde_json::to_vec_pretty(state).context("serializing director state")?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, data).with_context(|| format!("writing director state {}", tmp.display()))?;
    fs::rename(&tmp, &path)
        .with_context(|| format!("replacing director state {}", path.display()))?;
    Ok(())
}

fn director_state_path(config: &Config) -> PathBuf {
    PathBuf::from(&config.server.base_path)
        .join("_director")
        .join("state.json")
}

fn remove_snapshot_files(snapshot: &DirectorSnapshot) -> Result<()> {
    for path in [
        snapshot.path.clone(),
        format!("{}.kern", snapshot.path),
        format!("{}.meta", snapshot.path),
    ] {
        let path = Path::new(&path);
        if !path.exists() {
            continue;
        }
        if path.is_dir() {
            bail!(
                "snapshot path is unexpectedly a directory: {}",
                path.display()
            );
        }
        std::fs::remove_file(path)
            .with_context(|| format!("removing snapshot file {}", path.display()))?;
    }
    Ok(())
}

fn validate_artifact_name(artifact_name: &str) -> Result<()> {
    if artifact_name.is_empty() {
        bail!("artifact name must not be empty");
    }
    if artifact_name.contains('/') || artifact_name.contains(':') {
        bail!("artifact name must not contain '/' or ':'");
    }
    Ok(())
}
