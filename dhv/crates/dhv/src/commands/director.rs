use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use chrono::Utc;
use dhv_common::director::{
    DirectorArtifact, DirectorExecutionNode, DirectorExecutionTree, DirectorPolicy,
    DirectorReplayActionKind, DirectorReplayPath, DirectorRequest, DirectorResponse,
    DirectorSessionSource, DirectorSnapshot, SnapshotPolicy,
};
use dhv_common::protocol::{ClientMessage, ServerMessage, read_message, write_message};
use dhv_common::units::parse_branch_count;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use tokio::net::UnixStream;

use crate::cli::{
    DirectorArgs, DirectorArtifactCommand, DirectorBuildArgs, DirectorCommand, DirectorNodeCommand,
    DirectorSnapshotCommand, DirectorSnapshotPolicyArg,
};
use crate::config;
use crate::remote::is_on_server;

pub async fn run(args: DirectorArgs) -> Result<()> {
    let (cfg, repo_root) = config::load()?;

    if let DirectorCommand::Build(build_args) = &args.command {
        return build_artifact(&repo_root, build_args);
    }

    if let DirectorCommand::Artifact(artifact_args) = &args.command
        && let DirectorArtifactCommand::Upload {
            artifact_name,
            test_image,
        } = &artifact_args.command
    {
        return upload_artifact(&cfg, &repo_root, artifact_name, test_image.as_deref()).await;
    }

    if !is_on_server() {
        let relay_args = build_relay_args(&args);
        let relay_refs: Vec<&str> = relay_args.iter().map(String::as_str).collect();
        return crate::remote::relay(&cfg, &relay_refs).await;
    }

    let workspace = cfg.workspace.effective_name();
    let request = request_from_args(args, workspace)?;
    let mut stream = UnixStream::connect(&cfg.server.socket).await?;
    write_message(&mut stream, &ClientMessage::DirectorRequest { request }).await?;

    loop {
        let msg: ServerMessage = match read_message(&mut stream).await {
            Ok(msg) => msg,
            Err(err) => {
                if err.to_string().contains("early eof") {
                    return Ok(());
                }
                return Err(err);
            }
        };
        match msg {
            ServerMessage::DirectorResponse { response } => {
                let should_exit = handle_response(response)?;
                if should_exit {
                    return Ok(());
                }
            }
            ServerMessage::Error { message } => bail!("dhvd error: {}", message),
            other => bail!("unexpected response: {:?}", other),
        }
    }
}

fn request_from_args(args: DirectorArgs, workspace: String) -> Result<DirectorRequest> {
    match args.command {
        DirectorCommand::Artifact(args) => match args.command {
            DirectorArtifactCommand::List { workspace: _ } => {
                Ok(DirectorRequest::ListArtifacts { workspace })
            }
            DirectorArtifactCommand::Show { artifact_id } => Ok(DirectorRequest::GetArtifact {
                workspace,
                artifact_id,
            }),
            DirectorArtifactCommand::Upload {
                artifact_name,
                test_image: _,
            } => Ok(DirectorRequest::RegisterArtifact {
                workspace,
                artifact_name,
            }),
        },
        DirectorCommand::Snapshot(args) => match args.command {
            DirectorSnapshotCommand::Create { session_id, name } => {
                Ok(DirectorRequest::CreateSnapshot {
                    workspace,
                    session_id,
                    name,
                })
            }
            DirectorSnapshotCommand::List { session_id } => Ok(DirectorRequest::ListSnapshots {
                workspace,
                session_id,
            }),
            DirectorSnapshotCommand::Show { snapshot_id } => Ok(DirectorRequest::GetSnapshot {
                workspace,
                snapshot_id,
            }),
            DirectorSnapshotCommand::Delete { snapshot_id } => {
                Ok(DirectorRequest::DeleteSnapshot {
                    workspace,
                    snapshot_id,
                })
            }
        },
        DirectorCommand::Node(args) => match args.command {
            DirectorNodeCommand::List {
                session_id,
                parent_execution_node_id,
            } => Ok(DirectorRequest::ListExecutionNodes {
                workspace,
                session_id,
                parent_execution_node_id,
            }),
            DirectorNodeCommand::Show { execution_node_id } => {
                Ok(DirectorRequest::GetExecutionNode {
                    workspace,
                    execution_node_id,
                })
            }
        },
        DirectorCommand::Fork(args) => {
            if args.session_id.is_none()
                && args.execution_node_id.is_none()
                && args.snapshot_id.is_none()
                && args.snapshot_name.is_none()
            {
                bail!(
                    "director fork requires a session id, --execution-node-id, --snapshot-id, or --snapshot-name"
                );
            }
            Ok(DirectorRequest::ForkSession {
                workspace,
                session_id: args.session_id,
                execution_node_id: args.execution_node_id,
                snapshot_id: args.snapshot_id,
                snapshot_name: args.snapshot_name,
                policy: DirectorPolicy {
                    snapshot_policy: map_snapshot_policy(args.snapshot_policy),
                    pause_on_ready: !args.no_pause_on_ready,
                },
            })
        }
        DirectorCommand::PlanResumeAtReady {
            session_id,
            target_branch_count,
            target_probe_id,
        } => Ok(DirectorRequest::QueueResumeAtReady {
            workspace,
            session_id,
            target_branch_count: target_branch_count
                .as_deref()
                .map(parse_branch_count)
                .transpose()?,
            target_probe_id,
        }),
        DirectorCommand::Build(_) => bail!("director build should run locally"),
        DirectorCommand::Create(args) => Ok(DirectorRequest::CreateSession {
            workspace,
            source: create_source(args.artifact_id, args.snapshot_id)?,
            policy: DirectorPolicy {
                snapshot_policy: map_snapshot_policy(args.snapshot_policy),
                pause_on_ready: !args.no_pause_on_ready,
            },
        }),
        DirectorCommand::List { include_destroyed } => Ok(DirectorRequest::ListSessions {
            workspace,
            include_destroyed,
        }),
        DirectorCommand::Children {
            parent_execution_node_id,
        } => Ok(DirectorRequest::ListChildSessions {
            workspace,
            parent_execution_node_id,
        }),
        DirectorCommand::Tree(args) => {
            if args.session_id.is_none() && args.execution_node_id.is_none() {
                bail!("director tree requires a session id or --execution-node-id");
            }
            Ok(DirectorRequest::GetExecutionTree {
                workspace,
                session_id: args.session_id,
                execution_node_id: args.execution_node_id,
            })
        }
        DirectorCommand::Replay(args) => {
            if args.session_id.is_none()
                && args.execution_node_id.is_none()
                && args.snapshot_id.is_none()
            {
                bail!(
                    "director replay requires a session id, --execution-node-id, or --snapshot-id"
                );
            }
            Ok(DirectorRequest::GetReplayPath {
                workspace,
                session_id: args.session_id,
                execution_node_id: args.execution_node_id,
                snapshot_id: args.snapshot_id,
            })
        }
        DirectorCommand::Show {
            session_id,
            include_destroyed,
        } => Ok(DirectorRequest::GetSession {
            workspace,
            session_id,
            include_destroyed,
        }),
        DirectorCommand::SetPolicy {
            session_id,
            snapshot_policy,
            pause_on_ready,
            no_pause_on_ready,
        } => {
            let pause_on_ready = if pause_on_ready {
                Some(true)
            } else if no_pause_on_ready {
                Some(false)
            } else {
                None
            };
            if snapshot_policy.is_none() && pause_on_ready.is_none() {
                bail!(
                    "director set-policy requires --snapshot-policy, --pause-on-ready, or --no-pause-on-ready"
                );
            }
            Ok(DirectorRequest::SetSessionPolicy {
                workspace,
                session_id,
                snapshot_policy: snapshot_policy.map(map_snapshot_policy),
                pause_on_ready,
            })
        }
        DirectorCommand::Start { session_id } => Ok(DirectorRequest::StartSession {
            workspace,
            session_id,
        }),
        DirectorCommand::Pause { session_id } => Ok(DirectorRequest::PauseSession {
            workspace,
            session_id,
        }),
        DirectorCommand::Resume {
            session_id,
            expected_stop_seq,
            target_branch_count,
            target_probe_id,
        } => Ok(DirectorRequest::ResumeSession {
            workspace,
            session_id,
            expected_stop_seq,
            target_branch_count: target_branch_count
                .as_deref()
                .map(parse_branch_count)
                .transpose()?,
            target_probe_id,
        }),
        DirectorCommand::Destroy { session_id } => Ok(DirectorRequest::DestroySession {
            workspace,
            session_id,
        }),
        DirectorCommand::Events {
            session_id,
            from_seq,
        } => Ok(DirectorRequest::SubscribeEvents {
            workspace,
            session_id,
            from_seq,
        }),
        DirectorCommand::History {
            session_id,
            from_seq,
            limit,
        } => Ok(DirectorRequest::GetEventHistory {
            workspace,
            session_id,
            from_seq,
            limit,
        }),
        DirectorCommand::Registers {
            session_id,
            vcpu_id,
        } => Ok(DirectorRequest::GetRegisters {
            workspace,
            session_id,
            vcpu_id,
        }),
        DirectorCommand::Logs { session_id, tail } => Ok(DirectorRequest::GetSessionLogs {
            workspace,
            session_id,
            tail_lines: tail,
        }),
        DirectorCommand::Read {
            session_id,
            gpa,
            len,
        } => {
            let gpa = if gpa.starts_with("0x") || gpa.starts_with("0X") {
                u64::from_str_radix(&gpa[2..], 16)
            } else {
                gpa.parse::<u64>()
            }
            .map_err(|_| anyhow::anyhow!("invalid guest physical address: {}", gpa))?;
            Ok(DirectorRequest::ReadMemory {
                workspace,
                session_id,
                gpa,
                len,
            })
        }
        DirectorCommand::Write {
            session_id,
            gpa,
            data,
        } => {
            let gpa = if gpa.starts_with("0x") || gpa.starts_with("0X") {
                u64::from_str_radix(&gpa[2..], 16)
            } else {
                gpa.parse::<u64>()
            }
            .map_err(|_| anyhow::anyhow!("invalid guest physical address: {}", gpa))?;
            let data = decode_hex(data.trim_start_matches("0x").trim_start_matches("0X"))
                .map_err(|_| anyhow::anyhow!("invalid hex data: {}", data))?;
            Ok(DirectorRequest::WriteMemory {
                workspace,
                session_id,
                gpa,
                data,
            })
        }
        DirectorCommand::SetRegister {
            session_id,
            name,
            value,
        } => {
            let value = if value.starts_with("0x") || value.starts_with("0X") {
                u64::from_str_radix(&value[2..], 16)
            } else {
                value.parse::<u64>()
            }
            .map_err(|_| anyhow::anyhow!("invalid register value: {}", value))?;
            Ok(DirectorRequest::WriteRegisters {
                workspace,
                session_id,
                registers: vec![(name.clone(), value)],
            })
        }
        DirectorCommand::SetLogPatterns {
            session_id,
            log_stop_pattern,
            heuristic_ready_pattern,
        } => Ok(DirectorRequest::SetLogPatterns {
            workspace,
            session_id,
            log_stop_pattern: log_stop_pattern.clone(),
            heuristic_ready_pattern: heuristic_ready_pattern.clone(),
        }),
    }
}

fn build_relay_args(args: &DirectorArgs) -> Vec<String> {
    let mut relay_args = vec!["director".to_string()];

    match &args.command {
        DirectorCommand::Build(build) => {
            relay_args.push("build".to_string());
            if let Some(source_dir) = &build.source_dir {
                relay_args.push(source_dir.clone());
            }
            if let Some(output) = &build.output {
                relay_args.push("--output".to_string());
                relay_args.push(output.clone());
            }
            if let Some(compose) = &build.compose {
                relay_args.push("--compose".to_string());
                relay_args.push(compose.clone());
            }
            if let Some(ready_path) = &build.ready_path {
                relay_args.push("--ready-path".to_string());
                relay_args.push(ready_path.clone());
            }
            for image_tar in &build.image_tar {
                relay_args.push("--image-tar".to_string());
                relay_args.push(image_tar.clone());
            }
            if let Some(network_config) = &build.network_config {
                relay_args.push("--network-config".to_string());
                relay_args.push(network_config.clone());
            }
        }
        DirectorCommand::Artifact(args) => match &args.command {
            DirectorArtifactCommand::List { workspace } => {
                relay_args.push("artifact".to_string());
                relay_args.push("list".to_string());
                if let Some(workspace) = workspace {
                    relay_args.push("--workspace".to_string());
                    relay_args.push(workspace.clone());
                }
            }
            DirectorArtifactCommand::Show { artifact_id } => {
                relay_args.push("artifact".to_string());
                relay_args.push("show".to_string());
                relay_args.push(artifact_id.clone());
            }
            DirectorArtifactCommand::Upload {
                artifact_name,
                test_image,
            } => {
                relay_args.push("artifact".to_string());
                relay_args.push("upload".to_string());
                relay_args.push(artifact_name.clone());
                if let Some(test_image) = test_image {
                    relay_args.push("--test-image".to_string());
                    relay_args.push(test_image.clone());
                }
            }
        },
        DirectorCommand::Snapshot(args) => match &args.command {
            DirectorSnapshotCommand::Create { session_id, name } => {
                relay_args.push("snapshot".to_string());
                relay_args.push("create".to_string());
                relay_args.push(session_id.clone());
                if let Some(name) = name {
                    relay_args.push("--name".to_string());
                    relay_args.push(name.clone());
                }
            }
            DirectorSnapshotCommand::List { session_id } => {
                relay_args.push("snapshot".to_string());
                relay_args.push("list".to_string());
                if let Some(session_id) = session_id {
                    relay_args.push("--session-id".to_string());
                    relay_args.push(session_id.clone());
                }
            }
            DirectorSnapshotCommand::Show { snapshot_id } => {
                relay_args.push("snapshot".to_string());
                relay_args.push("show".to_string());
                relay_args.push(snapshot_id.clone());
            }
            DirectorSnapshotCommand::Delete { snapshot_id } => {
                relay_args.push("snapshot".to_string());
                relay_args.push("delete".to_string());
                relay_args.push(snapshot_id.clone());
            }
        },
        DirectorCommand::Node(args) => match &args.command {
            DirectorNodeCommand::List {
                session_id,
                parent_execution_node_id,
            } => {
                relay_args.push("node".to_string());
                relay_args.push("list".to_string());
                if let Some(session_id) = session_id {
                    relay_args.push("--session-id".to_string());
                    relay_args.push(session_id.clone());
                }
                if let Some(parent_execution_node_id) = parent_execution_node_id {
                    relay_args.push("--parent-execution-node-id".to_string());
                    relay_args.push(parent_execution_node_id.clone());
                }
            }
            DirectorNodeCommand::Show { execution_node_id } => {
                relay_args.push("node".to_string());
                relay_args.push("show".to_string());
                relay_args.push(execution_node_id.clone());
            }
        },
        DirectorCommand::Fork(args) => {
            relay_args.push("fork".to_string());
            if let Some(session_id) = &args.session_id {
                relay_args.push(session_id.clone());
            }
            if let Some(execution_node_id) = &args.execution_node_id {
                relay_args.push("--execution-node-id".to_string());
                relay_args.push(execution_node_id.clone());
            }
            if let Some(snapshot_id) = &args.snapshot_id {
                relay_args.push("--snapshot-id".to_string());
                relay_args.push(snapshot_id.clone());
            }
            if let Some(snapshot_name) = &args.snapshot_name {
                relay_args.push("--snapshot-name".to_string());
                relay_args.push(snapshot_name.clone());
            }
            relay_args.push("--snapshot-policy".to_string());
            relay_args.push(snapshot_policy_arg_name(&args.snapshot_policy).to_string());
            if args.no_pause_on_ready {
                relay_args.push("--no-pause-on-ready".to_string());
            }
        }
        DirectorCommand::Create(create) => {
            relay_args.push("create".to_string());
            if let Some(artifact_id) = &create.artifact_id {
                relay_args.push("--artifact-id".to_string());
                relay_args.push(artifact_id.clone());
            }
            if let Some(snapshot_id) = &create.snapshot_id {
                relay_args.push("--snapshot-id".to_string());
                relay_args.push(snapshot_id.clone());
            }
            relay_args.push("--snapshot-policy".to_string());
            relay_args.push(snapshot_policy_arg_name(&create.snapshot_policy).to_string());
            if create.no_pause_on_ready {
                relay_args.push("--no-pause-on-ready".to_string());
            }
        }
        DirectorCommand::PlanResumeAtReady {
            session_id,
            target_branch_count,
            target_probe_id,
        } => {
            relay_args.push("plan-resume-at-ready".to_string());
            if let Some(target_branch_count) = target_branch_count {
                relay_args.push("--target-branch-count".to_string());
                relay_args.push(target_branch_count.clone());
            }
            if let Some(target_probe_id) = target_probe_id {
                relay_args.push("--target-probe-id".to_string());
                relay_args.push(target_probe_id.to_string());
            }
            relay_args.push(session_id.clone());
        }
        DirectorCommand::List { include_destroyed } => {
            relay_args.push("list".to_string());
            if *include_destroyed {
                relay_args.push("--include-destroyed".to_string());
            }
        }
        DirectorCommand::Children {
            parent_execution_node_id,
        } => {
            relay_args.push("children".to_string());
            relay_args.push(parent_execution_node_id.clone());
        }
        DirectorCommand::Tree(args) => {
            relay_args.push("tree".to_string());
            if let Some(session_id) = &args.session_id {
                relay_args.push(session_id.clone());
            }
            if let Some(execution_node_id) = &args.execution_node_id {
                relay_args.push("--execution-node-id".to_string());
                relay_args.push(execution_node_id.clone());
            }
        }
        DirectorCommand::Replay(args) => {
            relay_args.push("replay".to_string());
            if let Some(session_id) = &args.session_id {
                relay_args.push(session_id.clone());
            }
            if let Some(execution_node_id) = &args.execution_node_id {
                relay_args.push("--execution-node-id".to_string());
                relay_args.push(execution_node_id.clone());
            }
            if let Some(snapshot_id) = &args.snapshot_id {
                relay_args.push("--snapshot-id".to_string());
                relay_args.push(snapshot_id.clone());
            }
        }
        DirectorCommand::Show {
            session_id,
            include_destroyed,
        } => {
            relay_args.push("show".to_string());
            if *include_destroyed {
                relay_args.push("--include-destroyed".to_string());
            }
            relay_args.push(session_id.clone());
        }
        DirectorCommand::SetPolicy {
            session_id,
            snapshot_policy,
            pause_on_ready,
            no_pause_on_ready,
        } => {
            relay_args.push("set-policy".to_string());
            if let Some(snapshot_policy) = snapshot_policy {
                relay_args.push("--snapshot-policy".to_string());
                relay_args.push(snapshot_policy_arg_name(snapshot_policy).to_string());
            }
            if *pause_on_ready {
                relay_args.push("--pause-on-ready".to_string());
            }
            if *no_pause_on_ready {
                relay_args.push("--no-pause-on-ready".to_string());
            }
            relay_args.push(session_id.clone());
        }
        DirectorCommand::Start { session_id } => {
            relay_args.push("start".to_string());
            relay_args.push(session_id.clone());
        }
        DirectorCommand::Pause { session_id } => {
            relay_args.push("pause".to_string());
            relay_args.push(session_id.clone());
        }
        DirectorCommand::Resume {
            session_id,
            expected_stop_seq,
            target_branch_count,
            target_probe_id,
        } => {
            relay_args.push("resume".to_string());
            if let Some(expected_stop_seq) = expected_stop_seq {
                relay_args.push("--expected-stop-seq".to_string());
                relay_args.push(expected_stop_seq.to_string());
            }
            if let Some(target_branch_count) = target_branch_count {
                relay_args.push("--target-branch-count".to_string());
                relay_args.push(target_branch_count.clone());
            }
            if let Some(target_probe_id) = target_probe_id {
                relay_args.push("--target-probe-id".to_string());
                relay_args.push(target_probe_id.to_string());
            }
            relay_args.push(session_id.clone());
        }
        DirectorCommand::Destroy { session_id } => {
            relay_args.push("destroy".to_string());
            relay_args.push(session_id.clone());
        }
        DirectorCommand::Events {
            session_id,
            from_seq,
        } => {
            relay_args.push("events".to_string());
            if let Some(session_id) = session_id {
                relay_args.push(session_id.clone());
            }
            if let Some(from_seq) = from_seq {
                relay_args.push("--from-seq".to_string());
                relay_args.push(from_seq.to_string());
            }
        }
        DirectorCommand::History {
            session_id,
            from_seq,
            limit,
        } => {
            relay_args.push("history".to_string());
            if let Some(from_seq) = from_seq {
                relay_args.push("--from-seq".to_string());
                relay_args.push(from_seq.to_string());
            }
            if let Some(limit) = limit {
                relay_args.push("--limit".to_string());
                relay_args.push(limit.to_string());
            }
            if let Some(session_id) = session_id {
                relay_args.push(session_id.clone());
            }
        }
        DirectorCommand::Registers {
            session_id,
            vcpu_id,
        } => {
            relay_args.push("registers".to_string());
            relay_args.push("--vcpu-id".to_string());
            relay_args.push(vcpu_id.to_string());
            relay_args.push(session_id.clone());
        }
        DirectorCommand::Logs { session_id, tail } => {
            relay_args.push("logs".to_string());
            if let Some(tail) = tail {
                relay_args.push("--tail".to_string());
                relay_args.push(tail.to_string());
            }
            relay_args.push(session_id.clone());
        }
        DirectorCommand::Read {
            session_id,
            gpa,
            len,
        } => {
            relay_args.push("read".to_string());
            relay_args.push("--len".to_string());
            relay_args.push(len.to_string());
            relay_args.push(gpa.clone());
            relay_args.push(session_id.clone());
        }
        DirectorCommand::Write {
            session_id,
            gpa,
            data,
        } => {
            relay_args.push("write".to_string());
            relay_args.push("--data".to_string());
            relay_args.push(data.clone());
            relay_args.push(gpa.clone());
            relay_args.push(session_id.clone());
        }
        DirectorCommand::SetRegister {
            session_id,
            name,
            value,
        } => {
            relay_args.push("set-register".to_string());
            relay_args.push("--name".to_string());
            relay_args.push(name.clone());
            relay_args.push("--value".to_string());
            relay_args.push(value.clone());
            relay_args.push(session_id.clone());
        }
        DirectorCommand::SetLogPatterns {
            session_id,
            log_stop_pattern,
            heuristic_ready_pattern,
        } => {
            relay_args.push("set-log-patterns".to_string());
            if let Some(pattern) = log_stop_pattern {
                relay_args.push("--log-stop-pattern".to_string());
                relay_args.push(pattern.clone());
            }
            if let Some(pattern) = heuristic_ready_pattern {
                relay_args.push("--heuristic-ready-pattern".to_string());
                relay_args.push(pattern.clone());
            }
            relay_args.push(session_id.clone());
        }
    }

    relay_args
}

fn handle_response(response: DirectorResponse) -> Result<bool> {
    match response {
        DirectorResponse::Artifacts { artifacts } => {
            if artifacts.is_empty() {
                println!("No director artifacts.");
            } else {
                println!(
                    "{:<18}  {:<12}  {:<8}  KERNEL",
                    "ARTIFACT ID", "WORKSPACE", "MODE"
                );
                for artifact in &artifacts {
                    println!(
                        "{:<18}  {:<12}  {:<8}  {}",
                        artifact.artifact_id,
                        artifact.workspace,
                        format!("{:?}", artifact.guest_mode).to_lowercase(),
                        artifact.kernel,
                    );
                }
            }
            Ok(true)
        }
        DirectorResponse::Artifact { artifact } => {
            print_artifact(&artifact);
            Ok(true)
        }
        DirectorResponse::ArtifactRegistered { artifact } => {
            print_artifact(&artifact);
            Ok(true)
        }
        DirectorResponse::SnapshotCreated { snapshot } => {
            print_snapshot(&snapshot);
            Ok(true)
        }
        DirectorResponse::Snapshots { snapshots } => {
            if snapshots.is_empty() {
                println!("No director snapshots.");
            } else {
                println!(
                    "{:<18}  {:<14}  {:<12}  PATH",
                    "SNAPSHOT ID", "SESSION ID", "WORKSPACE"
                );
                for snapshot in &snapshots {
                    println!(
                        "{:<18}  {:<14}  {:<12}  {}",
                        snapshot.snapshot_id,
                        snapshot.session_id,
                        snapshot.workspace,
                        snapshot.path,
                    );
                }
            }
            Ok(true)
        }
        DirectorResponse::Snapshot { snapshot } => {
            print_snapshot(&snapshot);
            Ok(true)
        }
        DirectorResponse::SnapshotDeleted { snapshot_id } => {
            println!("Deleted director snapshot {}.", snapshot_id);
            Ok(true)
        }
        DirectorResponse::ExecutionNodes { nodes } => {
            if nodes.is_empty() {
                println!("No execution nodes.");
            } else {
                println!(
                    "{:<18}  {:<14}  {:<18}  KIND",
                    "NODE ID", "SESSION ID", "PARENT NODE"
                );
                for node in &nodes {
                    println!(
                        "{:<18}  {:<14}  {:<18}  {:?}",
                        node.execution_node_id,
                        node.session_id,
                        node.parent_execution_node_id.as_deref().unwrap_or("-"),
                        node.kind,
                    );
                }
            }
            Ok(true)
        }
        DirectorResponse::ExecutionNode { node } => {
            print_execution_node(&node);
            Ok(true)
        }
        DirectorResponse::ExecutionTree { tree } => {
            print_execution_tree(&tree);
            Ok(true)
        }
        DirectorResponse::ReplayPath { path } => {
            print_replay_path(&path);
            Ok(true)
        }
        DirectorResponse::SessionForked { session } => {
            print_session(&session);
            Ok(true)
        }
        DirectorResponse::SessionCreated { session } => {
            print_session(&session);
            Ok(true)
        }
        DirectorResponse::Sessions { sessions } => {
            if sessions.is_empty() {
                println!("No director sessions.");
            } else {
                println!(
                    "{:<14}  {:<12}  {:<15}  {:<8}  SOURCE",
                    "SESSION ID", "WORKSPACE", "STATE", "VM"
                );
                for session in &sessions {
                    println!(
                        "{:<14}  {:<12}  {:<15}  {:<8}  {}",
                        session.session_id,
                        session.workspace,
                        format!("{:?}", session.state).to_lowercase(),
                        session.vm_id,
                        format_source(&session.source)
                    );
                }
            }
            Ok(true)
        }
        DirectorResponse::Session { session } => {
            print_session(&session);
            Ok(true)
        }
        DirectorResponse::SessionDestroyed { session_id } => {
            println!("Destroyed session {}", session_id);
            Ok(true)
        }
        DirectorResponse::Subscribed { next_seq } => {
            eprintln!("Subscribed to director events (next_seq={})", next_seq);
            Ok(false)
        }
        DirectorResponse::Event { event } => {
            println!("{}", format_event_line(&event));
            Ok(false)
        }
        DirectorResponse::EventHistory { events } => {
            if events.is_empty() {
                println!("No director events.");
            } else {
                for event in &events {
                    println!("{}", format_event_line(event));
                }
            }
            Ok(false)
        }
        DirectorResponse::Registers { registers } => {
            println!("session_id: {}", registers.session_id);
            println!("vm_id:      {}", registers.vm_id);
            println!("vcpu_id:    {}", registers.vcpu_id);
            if let Some(v) = registers.rip {
                println!("rip:        0x{:016x}", v);
            }
            if let Some(v) = registers.rsp {
                println!("rsp:        0x{:016x}", v);
            }
            if let Some(v) = registers.rax {
                println!("rax:        0x{:016x}", v);
            }
            if let Some(v) = registers.rbx {
                println!("rbx:        0x{:016x}", v);
            }
            if let Some(v) = registers.rcx {
                println!("rcx:        0x{:016x}", v);
            }
            if let Some(v) = registers.rdx {
                println!("rdx:        0x{:016x}", v);
            }
            if let Some(v) = registers.rsi {
                println!("rsi:        0x{:016x}", v);
            }
            if let Some(v) = registers.rdi {
                println!("rdi:        0x{:016x}", v);
            }
            if let Some(v) = registers.rbp {
                println!("rbp:        0x{:016x}", v);
            }
            if let Some(v) = registers.r8 {
                println!("r8:         0x{:016x}", v);
            }
            if let Some(v) = registers.r9 {
                println!("r9:         0x{:016x}", v);
            }
            if let Some(v) = registers.r10 {
                println!("r10:        0x{:016x}", v);
            }
            if let Some(v) = registers.r11 {
                println!("r11:        0x{:016x}", v);
            }
            if let Some(v) = registers.r12 {
                println!("r12:        0x{:016x}", v);
            }
            if let Some(v) = registers.r13 {
                println!("r13:        0x{:016x}", v);
            }
            if let Some(v) = registers.r14 {
                println!("r14:        0x{:016x}", v);
            }
            if let Some(v) = registers.r15 {
                println!("r15:        0x{:016x}", v);
            }
            if let Some(v) = registers.rflags {
                println!("rflags:     0x{:016x}", v);
            }
            Ok(true)
        }
        DirectorResponse::SessionLogs { logs } => {
            println!("session_id: {}", logs.session_id);
            println!("vm_id:      {}", logs.vm_id);
            if !logs.stdout.is_empty() {
                println!("\n--- stdout ---\n{}", logs.stdout);
            }
            if !logs.stderr.is_empty() {
                println!("\n--- stderr ---\n{}", logs.stderr);
            }
            Ok(true)
        }
        DirectorResponse::Memory { data } => {
            println!("Read {} bytes", data.len());
            print_hex_dump(&data);
            Ok(true)
        }
        DirectorResponse::Ok => {
            println!("Ok");
            Ok(true)
        }
    }
}

fn print_hex_dump(data: &[u8]) {
    for chunk in data.chunks(16) {
        let offset = chunk.as_ptr() as usize - data.as_ptr() as usize;
        print!("{:08x}  ", offset);
        for byte in chunk {
            print!("{:02x} ", byte);
        }
        for _ in 0..(16 - chunk.len()) {
            print!("   ");
        }
        print!(" |");
        for byte in chunk {
            if byte.is_ascii_graphic() || *byte == b' ' {
                print!("{}", *byte as char);
            } else {
                print!(".");
            }
        }
        println!("|");
    }
}

fn format_event_line(event: &dhv_common::director::DirectorEvent) -> String {
    let mut line = format!(
        "{} seq={} session={} vm={} vcpu={} kind={:?} state={:?}",
        event.at.to_rfc3339(),
        event.seq,
        event.session_id,
        event.vm_id,
        event.vcpu_id,
        event.kind,
        event.state
    );
    if let Some(stop_seq) = event.stop_seq {
        line.push_str(&format!(" stop_seq={}", stop_seq));
    }
    if let Some(branch_count) = event.branch_count {
        line.push_str(&format!(" branch_count={}", branch_count));
    }
    if let Some(vtime_ns) = event.vtime_ns {
        line.push_str(&format!(" vtime_ns={}", vtime_ns));
    }
    if let Some(probe_id) = event.probe_id {
        line.push_str(&format!(" probe_id={}", probe_id));
    }
    if let Some(probe_arg0) = event.probe_arg0 {
        line.push_str(&format!(" probe_arg0={}", probe_arg0));
    }
    if let Some(probe_arg1) = event.probe_arg1 {
        line.push_str(&format!(" probe_arg1={}", probe_arg1));
    }
    if let Some(probe_arg2) = event.probe_arg2 {
        line.push_str(&format!(" probe_arg2={}", probe_arg2));
    }
    line
}

fn print_session(session: &dhv_common::director::DirectorSession) {
    println!("session_id:        {}", session.session_id);
    println!("workspace:         {}", session.workspace);
    println!("vm_id:             {}", session.vm_id);
    println!("vcpu_id:           {}", session.vcpu_id);
    println!("state:             {:?}", session.state);
    println!("source:            {}", format_source(&session.source));
    println!("snapshot_policy:   {:?}", session.policy.snapshot_policy);
    println!("pause_on_ready:    {}", session.policy.pause_on_ready);
    println!(
        "parent_execution_node_id: {}",
        session.parent_execution_node_id.as_deref().unwrap_or("-")
    );
    println!(
        "execution_node_id: {}",
        session.execution_node_id.as_deref().unwrap_or("-")
    );
    if let Some(stop) = &session.current_stop {
        println!("current_stop_kind: {:?}", stop.kind);
        println!("current_stop_seq:  {}", stop.stop_seq);
        println!("current_branch_count: {}", stop.branch_count);
        println!("current_vtime_ns: {}", stop.vtime_ns);
        println!("current_probe_id: {}", stop.probe_id);
        println!("current_probe_arg0: {}", stop.probe_arg0.unwrap_or(0));
        println!("current_probe_arg1: {}", stop.probe_arg1.unwrap_or(0));
        println!("current_probe_arg2: {}", stop.probe_arg2.unwrap_or(0));
        println!("current_stop_vcpu_id: {}", stop.vcpu_id);
    }
    println!("queued_resume_at_ready: {}", session.queued_resume_at_ready);
    println!(
        "queued_resume_target_branch_count: {}",
        session
            .queued_resume_target_branch_count
            .map(|count| count.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    println!(
        "queued_resume_target_probe_id: {}",
        session
            .queued_resume_target_probe_id
            .map(|id| id.to_string())
            .unwrap_or_else(|| "-".to_string())
    );
    println!("created_at:        {}", session.created_at.to_rfc3339());
    println!("updated_at:        {}", session.updated_at.to_rfc3339());
}

fn print_artifact(artifact: &DirectorArtifact) {
    println!("artifact_id:  {}", artifact.artifact_id);
    println!("workspace:    {}", artifact.workspace);
    println!("name:         {}", artifact.artifact_name);
    println!(
        "guest_mode:   {}",
        format!("{:?}", artifact.guest_mode).to_lowercase()
    );
    println!("kernel:       {}", artifact.kernel);
    println!(
        "initramfs:    {}",
        artifact.initramfs.as_deref().unwrap_or("-")
    );
    println!(
        "base_image:   {}",
        artifact.base_image.as_deref().unwrap_or("-")
    );
    println!(
        "test_image:   {}",
        artifact.test_image.as_deref().unwrap_or("-")
    );
    println!("created_at:   {}", artifact.created_at.to_rfc3339());
}

fn print_snapshot(snapshot: &DirectorSnapshot) {
    println!("snapshot_id:  {}", snapshot.snapshot_id);
    println!("session_id:   {}", snapshot.session_id);
    println!("workspace:    {}", snapshot.workspace);
    println!("vm_id:        {}", snapshot.vm_id);
    println!("name:         {}", snapshot.name.as_deref().unwrap_or("-"));
    println!("path:         {}", snapshot.path);
    println!(
        "execution_node_id: {}",
        snapshot.execution_node_id.as_deref().unwrap_or("-")
    );
    if let Some(stop) = &snapshot.stop {
        println!("stop_kind:    {:?}", stop.kind);
        println!("stop_seq:     {}", stop.stop_seq);
        println!("branch_count: {}", stop.branch_count);
        println!("vtime_ns:     {}", stop.vtime_ns);
        println!("probe_id:     {}", stop.probe_id);
        println!("probe_arg0:   {}", stop.probe_arg0.unwrap_or(0));
        println!("stop_vcpu_id: {}", stop.vcpu_id);
    }
    println!("created_at:   {}", snapshot.created_at.to_rfc3339());
}

fn print_execution_node(node: &DirectorExecutionNode) {
    println!("execution_node_id:      {}", node.execution_node_id);
    println!("workspace:              {}", node.workspace);
    println!("session_id:             {}", node.session_id);
    println!(
        "parent_execution_node_id: {}",
        node.parent_execution_node_id.as_deref().unwrap_or("-")
    );
    println!(
        "snapshot_id:            {}",
        node.snapshot_id.as_deref().unwrap_or("-")
    );
    println!("vm_id:                  {}", node.vm_id);
    println!("vcpu_id:                {}", node.vcpu_id);
    println!("kind:                   {:?}", node.kind);
    println!("stop_seq:               {}", node.stop_seq);
    println!("branch_count:           {}", node.branch_count);
    println!("vtime_ns:               {}", node.vtime_ns);
    println!("probe_id:               {}", node.probe_id);
    println!("probe_arg0:             {}", node.probe_arg0.unwrap_or(0));
    println!("probe_arg1:             {}", node.probe_arg1.unwrap_or(0));
    println!("probe_arg2:             {}", node.probe_arg2.unwrap_or(0));
    println!("created_at:             {}", node.created_at.to_rfc3339());
}

fn print_execution_tree(tree: &DirectorExecutionTree) {
    if tree.levels.is_empty() {
        println!("No execution tree nodes.");
        return;
    }

    println!(
        "root_session_id: {}",
        tree.root_session_id.as_deref().unwrap_or("-")
    );
    for (idx, level) in tree.levels.iter().enumerate() {
        let node = &level.node;
        println!();
        println!("level:                  {}", idx);
        println!("execution_node_id:      {}", node.execution_node_id);
        println!("session_id:             {}", node.session_id);
        println!(
            "parent_execution_node_id: {}",
            node.parent_execution_node_id.as_deref().unwrap_or("-")
        );
        println!("kind:                   {:?}", node.kind);
        println!("stop_seq:               {}", node.stop_seq);
        println!("branch_count:           {}", node.branch_count);
        println!("vtime_ns:               {}", node.vtime_ns);
        println!("probe_id:               {}", node.probe_id);
        println!("probe_arg0:             {}", node.probe_arg0.unwrap_or(0));
        println!("probe_arg1:             {}", node.probe_arg1.unwrap_or(0));
        println!("probe_arg2:             {}", node.probe_arg2.unwrap_or(0));
        println!(
            "snapshot_id:            {}",
            node.snapshot_id.as_deref().unwrap_or("-")
        );
        if level.child_sessions.is_empty() {
            println!("children:               -");
        } else {
            println!("children:");
            for child in &level.child_sessions {
                println!(
                    "  {} {} {}",
                    child.session_id,
                    format!("{:?}", child.state).to_lowercase(),
                    format_source(&child.source)
                );
            }
        }
    }
}

fn print_replay_path(path: &DirectorReplayPath) {
    if path.actions.is_empty() {
        println!("No replay actions.");
        return;
    }

    println!("target_replay_action_id: {}", path.target_replay_action_id);
    for (idx, action) in path.actions.iter().enumerate() {
        println!();
        println!("step:                    {}", idx);
        println!("replay_action_id:        {}", action.replay_action_id);
        println!("session_id:              {}", action.session_id);
        println!(
            "parent_replay_action_id: {}",
            action.parent_replay_action_id.as_deref().unwrap_or("-")
        );
        println!(
            "execution_node_id:       {}",
            action.execution_node_id.as_deref().unwrap_or("-")
        );
        println!("at:                      {}", action.at.to_rfc3339());
        match &action.kind {
            DirectorReplayActionKind::CreateFromArtifact { artifact_id } => {
                println!("kind:                    create_from_artifact");
                println!("artifact_id:             {}", artifact_id);
            }
            DirectorReplayActionKind::CreateFromSnapshot {
                snapshot_id,
                source_execution_node_id,
            } => {
                println!("kind:                    create_from_snapshot");
                println!("snapshot_id:             {}", snapshot_id);
                println!(
                    "source_execution_node_id: {}",
                    source_execution_node_id.as_deref().unwrap_or("-")
                );
            }
            DirectorReplayActionKind::ForkFromSnapshot {
                snapshot_id,
                parent_execution_node_id,
            } => {
                println!("kind:                    fork_from_snapshot");
                println!("snapshot_id:             {}", snapshot_id);
                println!(
                    "parent_execution_node_id: {}",
                    parent_execution_node_id.as_deref().unwrap_or("-")
                );
            }
            DirectorReplayActionKind::Pause {
                from_state,
                to_state,
            } => {
                println!("kind:                    pause");
                println!("from_state:              {:?}", from_state);
                println!("to_state:                {:?}", to_state);
            }
            DirectorReplayActionKind::Resume {
                from_state,
                to_state,
                target_branch_count,
                target_probe_id,
            } => {
                println!("kind:                    resume");
                println!("from_state:              {:?}", from_state);
                println!("to_state:                {:?}", to_state);
                println!(
                    "target_branch_count:      {}",
                    target_branch_count
                        .map(|count| count.to_string())
                        .unwrap_or_else(|| "-".to_string())
                );
                println!(
                    "target_probe_id:          {}",
                    target_probe_id
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| "-".to_string())
                );
            }
            DirectorReplayActionKind::Destroy => {
                println!("kind:                    destroy");
            }
            DirectorReplayActionKind::Stop {
                stop_kind,
                stop_seq,
                branch_count,
                vtime_ns,
                probe_id,
                probe_arg0,
                probe_arg1,
                probe_arg2,
                vcpu_id,
                ..
            } => {
                println!("kind:                    stop");
                println!("stop_kind:               {:?}", stop_kind);
                println!("stop_seq:                {}", stop_seq);
                println!("branch_count:            {}", branch_count);
                println!("vtime_ns:                {}", vtime_ns);
                println!("probe_id:                {}", probe_id);
                println!("probe_arg0:              {}", probe_arg0.unwrap_or(0));
                println!("probe_arg1:              {}", probe_arg1.unwrap_or(0));
                println!("probe_arg2:              {}", probe_arg2.unwrap_or(0));
                println!("vcpu_id:                 {}", vcpu_id);
            }
        }
    }
}

fn format_source(source: &DirectorSessionSource) -> String {
    match source {
        DirectorSessionSource::Artifact { artifact_id } => format!("artifact:{}", artifact_id),
        DirectorSessionSource::Snapshot { snapshot_id } => format!("snapshot:{}", snapshot_id),
    }
}

fn create_source(
    artifact_id: Option<String>,
    snapshot_id: Option<String>,
) -> Result<DirectorSessionSource> {
    match (artifact_id, snapshot_id) {
        (Some(artifact_id), None) => Ok(DirectorSessionSource::Artifact { artifact_id }),
        (None, Some(snapshot_id)) => Ok(DirectorSessionSource::Snapshot { snapshot_id }),
        (None, None) => bail!("director create requires --artifact-id or --snapshot-id"),
        (Some(_), Some(_)) => bail!("director create accepts only one session source"),
    }
}

fn map_snapshot_policy(policy: DirectorSnapshotPolicyArg) -> SnapshotPolicy {
    match policy {
        DirectorSnapshotPolicyArg::ManualOnly => SnapshotPolicy::ManualOnly,
        DirectorSnapshotPolicyArg::OnNamedState => SnapshotPolicy::OnNamedState,
        DirectorSnapshotPolicyArg::BeforeFirstFork => SnapshotPolicy::BeforeFirstFork,
        DirectorSnapshotPolicyArg::OnEviction => SnapshotPolicy::OnEviction,
    }
}

fn snapshot_policy_arg_name(policy: &DirectorSnapshotPolicyArg) -> &'static str {
    match policy {
        DirectorSnapshotPolicyArg::ManualOnly => "manual-only",
        DirectorSnapshotPolicyArg::OnNamedState => "on-named-state",
        DirectorSnapshotPolicyArg::BeforeFirstFork => "before-first-fork",
        DirectorSnapshotPolicyArg::OnEviction => "on-eviction",
    }
}

async fn upload_artifact(
    cfg: &dhv_common::config::Config,
    repo_root: &Path,
    artifact_name: &str,
    test_image_override: Option<&str>,
) -> Result<()> {
    validate_artifact_name(artifact_name)?;

    if is_on_server() {
        let workspace = cfg.workspace.effective_name();
        let request = DirectorRequest::RegisterArtifact {
            workspace,
            artifact_name: artifact_name.to_string(),
        };
        return send_request(cfg, request).await;
    }

    crate::remote::relay(cfg, &["push", "--check-only"]).await?;
    rsync_artifact_bundle(cfg, repo_root, artifact_name, test_image_override)?;
    crate::remote::relay(cfg, &["director", "artifact", "upload", artifact_name]).await
}

fn build_artifact(repo_root: &Path, args: &DirectorBuildArgs) -> Result<()> {
    let guest_root = repo_root
        .parent()
        .map(|parent| parent.join("dhyve-guest"))
        .filter(|path| path.is_dir())
        .context("expected sibling ../dhyve-guest repository for director build")?;
    let output = args
        .output
        .as_ref()
        .map(|output| resolve_build_path(repo_root, output))
        .unwrap_or_else(|| {
            let name = args
                .source_dir
                .as_deref()
                .and_then(|source_dir| Path::new(source_dir).file_name())
                .and_then(|name| name.to_str())
                .or_else(|| args.compose.as_deref().and_then(stem_name))
                .unwrap_or("director-layer");
            repo_root.join(format!("{}.xfs.img", name))
        });
    let script = guest_root.join("build_test_layer.sh");

    let source_dir = if let Some(source_dir) = &args.source_dir {
        if args.compose.is_some() {
            bail!("director build accepts either a source directory or --compose inputs");
        }
        resolve_build_path(repo_root, source_dir)
    } else if let Some(compose) = &args.compose {
        create_director_compose_source(repo_root, &guest_root, args, compose)?
    } else {
        bail!("director build requires a source directory or --compose");
    };

    if !source_dir.is_dir() {
        bail!(
            "director build source directory not found: {}",
            source_dir.display()
        );
    }
    if !script.is_file() {
        bail!("director build helper not found: {}", script.display());
    }

    let status = std::process::Command::new(&script)
        .arg(&source_dir)
        .arg(&output)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .with_context(|| format!("running {}", script.display()))?;
    if !status.success() {
        bail!("director build failed with exit code {:?}", status.code());
    }

    write_build_manifest(repo_root, args, &source_dir, &output)?;

    println!("Built director test image: {}", output.display());
    println!("Build manifest: {}", manifest_path(&output).display());
    println!(
        "Upload with: dhv director artifact upload <artifact-name> --test-image {}",
        output.display()
    );
    Ok(())
}

async fn send_request(cfg: &dhv_common::config::Config, request: DirectorRequest) -> Result<()> {
    let mut stream = UnixStream::connect(&cfg.server.socket).await?;
    write_message(&mut stream, &ClientMessage::DirectorRequest { request }).await?;

    loop {
        let msg: ServerMessage = read_message(&mut stream).await?;
        match msg {
            ServerMessage::DirectorResponse { response } => {
                let should_exit = handle_response(response)?;
                if should_exit {
                    return Ok(());
                }
            }
            ServerMessage::Error { message } => bail!("dhvd error: {}", message),
            other => bail!("unexpected response: {:?}", other),
        }
    }
}

fn decode_hex(s: &str) -> Result<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        bail!("hex string must have even length");
    }
    let mut bytes = Vec::with_capacity(s.len() / 2);
    for chunk in s.as_bytes().chunks(2) {
        let hex = std::str::from_utf8(chunk)?;
        bytes.push(u8::from_str_radix(hex, 16)?);
    }
    Ok(bytes)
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

fn rsync_artifact_bundle(
    cfg: &dhv_common::config::Config,
    repo_root: &Path,
    artifact_name: &str,
    test_image_override: Option<&str>,
) -> Result<()> {
    let artifacts = cfg
        .artifacts
        .as_ref()
        .context("`[artifacts]` config is required for `dhv director artifact upload`")?;
    let test_image_override = test_image_override.map(PathBuf::from);
    let workspace = cfg.workspace.effective_name();
    let remote_path = format!(
        "{}/{}/build/director-artifacts/{}",
        cfg.server.base_path, workspace, artifact_name
    );
    let images_path = format!("{}/{}/build/images", cfg.server.base_path, workspace);
    let seed_labels = [
        "vmlinuz-dhyve",
        "initramfs-dhyve",
        "alpine-base.xfs.img",
        "test-layer.xfs.img",
    ];
    let seed_cmd = format!(
        "mkdir -p '{remote}' && for label in {labels}; do if [ -f '{images}'/\"$label\" ]; then ln -f '{images}'/\"$label\" '{remote}'/\"$label\" 2>/dev/null || cp -fp '{images}'/\"$label\" '{remote}'/\"$label\"; fi; done",
        remote = shell_single_quote(&remote_path),
        images = shell_single_quote(&images_path),
        labels = seed_labels.join(" "),
    );
    let mkdir_status = std::process::Command::new("ssh")
        .arg(format!("{}@{}", cfg.server.user, cfg.server.host))
        .arg(seed_cmd)
        .status()
        .context("creating remote director artifact directory")?;
    if !mkdir_status.success() {
        bail!(
            "creating remote artifact directory failed with exit code {:?}",
            mkdir_status.code()
        );
    }

    let remote_dir = format!(
        "{}@{}:{}/{}/build/director-artifacts/{}/",
        cfg.server.user, cfg.server.host, cfg.server.base_path, workspace, artifact_name
    );

    let pairs: [(Option<PathBuf>, &str); 4] = [
        (artifacts.vmlinuz.clone(), "vmlinuz-dhyve"),
        (artifacts.initramfs.clone(), "initramfs-dhyve"),
        (artifacts.base_image.clone(), "alpine-base.xfs.img"),
        (
            test_image_override.or_else(|| artifacts.test_image.clone()),
            "test-layer.xfs.img",
        ),
    ];

    let required = match cfg.test.mode {
        dhv_common::config::GuestMode::Alpine => ["vmlinuz-dhyve", "alpine-base.xfs.img"],
        dhv_common::config::GuestMode::Bare => ["vmlinuz-dhyve", ""],
    };

    for required_label in required {
        if required_label.is_empty() {
            continue;
        }
        let has_required = pairs.iter().any(|(path, label)| {
            *label == required_label
                && path
                    .as_ref()
                    .map(|p| resolve_artifact_path(repo_root, p).exists())
                    .unwrap_or(false)
        });
        if !has_required {
            bail!(
                "required artifact {} is missing from `[artifacts]`",
                required_label
            );
        }
    }

    for (cfg_path, label) in pairs {
        let Some(cfg_path) = cfg_path.as_ref() else {
            continue;
        };
        let resolved = resolve_artifact_path(repo_root, cfg_path);
        if !resolved.exists() {
            bail!("artifact {} not found at {}", label, resolved.display());
        }
        println!("Uploading {}...", label);
        let remote_dest = format!("{}{}", remote_dir, label);
        let status = std::process::Command::new("rsync")
            .args(["-az"])
            .arg(&resolved)
            .arg(&remote_dest)
            .status()
            .with_context(|| format!("running rsync for {}", label))?;
        if !status.success() {
            bail!("rsync {} failed with exit code {:?}", label, status.code());
        }
    }

    Ok(())
}

fn resolve_build_path(repo_root: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        repo_root.join(path)
    }
}

fn create_director_compose_source(
    repo_root: &Path,
    guest_root: &Path,
    args: &DirectorBuildArgs,
    compose: &str,
) -> Result<PathBuf> {
    let ready_path = args
        .ready_path
        .as_deref()
        .context("director build --compose requires --ready-path")?;
    if args.image_tar.is_empty() {
        bail!("director build --compose requires at least one --image-tar");
    }

    let compose_path = resolve_build_path(repo_root, compose);
    let network_config = args
        .network_config
        .as_deref()
        .map(|path| resolve_build_path(repo_root, path));
    let image_tars: Vec<PathBuf> = args
        .image_tar
        .iter()
        .map(|path| resolve_build_path(repo_root, path))
        .collect();

    if !compose_path.is_file() {
        bail!("compose file not found: {}", compose_path.display());
    }
    for image_tar in &image_tars {
        if !image_tar.is_file() {
            bail!("image tar not found: {}", image_tar.display());
        }
    }
    if let Some(network_config) = &network_config
        && !network_config.is_file()
    {
        bail!("network config not found: {}", network_config.display());
    }

    let template_dir = guest_root.join("test-layers/director-compose");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let staging_dir = std::env::temp_dir().join(format!("dhv-director-compose-{}", stamp));
    fs::create_dir_all(staging_dir.join("images"))?;
    copy_dir_contents(&template_dir, &staging_dir)?;
    fs::copy(&compose_path, staging_dir.join("compose.yaml"))?;
    fs::write(staging_dir.join("ready"), format!("{}\n", ready_path))?;
    if let Some(network_config) = &network_config {
        fs::copy(network_config, staging_dir.join("network.conflist"))?;
    }
    for image_tar in &image_tars {
        let file_name = image_tar
            .file_name()
            .context("image tar missing file name")?;
        fs::copy(image_tar, staging_dir.join("images").join(file_name))?;
    }
    set_script_executable(&staging_dir.join("init.sh"))?;
    set_script_executable(&staging_dir.join("prepare.sh"))?;

    Ok(staging_dir)
}

fn copy_dir_contents(src: &Path, dst: &Path) -> Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir_all(&dst_path)?;
            copy_dir_contents(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn stem_name(path: &str) -> Option<&str> {
    Path::new(path).file_stem().and_then(|name| name.to_str())
}

fn set_script_executable(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

fn write_build_manifest(
    repo_root: &Path,
    args: &DirectorBuildArgs,
    source_dir: &Path,
    output: &Path,
) -> Result<()> {
    let manifest = serde_json::json!({
        "type": "director_build_manifest",
        "built_at": Utc::now().to_rfc3339(),
        "output": output.display().to_string(),
        "output_sha256": sha256_file(output)?,
        "source_dir": source_dir.display().to_string(),
        "compose": args.compose.as_deref().map(|path| {
            let resolved = resolve_build_path(repo_root, path);
            serde_json::json!({
                "path": resolved.display().to_string(),
                "sha256": sha256_file(&resolved).ok(),
            })
        }),
        "ready_path": args.ready_path,
        "image_tars": args.image_tar.iter().map(|path| {
            let resolved = resolve_build_path(repo_root, path);
            serde_json::json!({
                "path": resolved.display().to_string(),
                "sha256": sha256_file(&resolved).ok(),
            })
        }).collect::<Vec<_>>(),
        "network_config": args.network_config.as_deref().map(|path| {
            let resolved = resolve_build_path(repo_root, path);
            serde_json::json!({
                "path": resolved.display().to_string(),
                "sha256": sha256_file(&resolved).ok(),
            })
        }),
    });
    fs::write(manifest_path(output), serde_json::to_vec_pretty(&manifest)?)?;
    Ok(())
}

fn manifest_path(output: &Path) -> PathBuf {
    let file_name = output
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| format!("{}.manifest.json", name))
        .unwrap_or_else(|| "director-build.manifest.json".to_string());
    output.with_file_name(file_name)
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path)?;
    let digest = Sha256::digest(bytes);
    Ok(format!("{:x}", digest))
}

fn resolve_artifact_path(repo_root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo_root.join(path)
    }
}

fn shell_single_quote(value: &str) -> String {
    value.replace('\'', r#"'\''"#)
}
