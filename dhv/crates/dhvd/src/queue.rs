use anyhow::Result;
use chrono::{DateTime, Utc};
use dhv_common::config::Config;
use dhv_common::protocol::{
    ClientMessage, JobState, QueueEntry, RunMetadata, RunOutcome, ServerMessage, Stream,
    read_message, write_message,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::net::UnixStream;
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, watch};
use tracing::info;
use uuid::Uuid;

use crate::debug_session::DebugSession;
use crate::director::DirectorService;
use crate::runner::JobRunner;

fn format_error_chain(err: &anyhow::Error) -> String {
    let mut parts = Vec::new();
    for cause in err.chain() {
        parts.push(cause.to_string());
    }
    parts.join(": ")
}

// ---------------------------------------------------------------------------
// Internal job representation
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct PendingJob {
    pub test_id: String,
    pub workspace: String,
    pub runs: u32,
    pub fail_fast_on_divergence: bool,
    pub max_branches: String,
    pub seed: String,
    pub verbose: bool,
    /// Per-run timeout in seconds.
    pub timeout: u64,
    pub queued_at: DateTime<Utc>,
    /// Channel to push ServerMessages back to the connected client.
    pub response_tx: mpsc::Sender<ServerMessage>,
    /// Fired when this job is cancelled so the test runner can break out of
    /// its bhyve loop immediately.
    pub cancel_notify: Arc<Notify>,
}

// ---------------------------------------------------------------------------
// Daemon state
// ---------------------------------------------------------------------------

pub struct Daemon {
    pub config: Config,
    director: Arc<DirectorService>,
    inner: AsyncMutex<DaemonInner>,
}

struct DaemonInner {
    queue: VecDeque<PendingJob>,
    running: Option<RunningJob>,
    debug: Option<DebugSession>,
    /// Notifies the executor loop that a job is available.
    job_tx: watch::Sender<()>,
}

struct RunningJob {
    test_id: String,
    workspace: String,
    /// PID of the test process; set once the child is spawned.
    pid: Arc<Mutex<Option<u32>>>,
    /// Fired on cancel so the test runner breaks out of its bhyve loop.
    cancel_notify: Arc<Notify>,
}

impl Daemon {
    pub fn new(config: Config) -> Self {
        let (job_tx, _) = watch::channel(());
        let director = Arc::new(DirectorService::new(config.clone()));
        Self {
            config,
            director,
            inner: AsyncMutex::new(DaemonInner {
                queue: VecDeque::new(),
                running: None,
                debug: None,
                job_tx,
            }),
        }
    }

    // -----------------------------------------------------------------------
    // Background executor — single-threaded job execution
    // -----------------------------------------------------------------------

    pub async fn run_executor(self: &Arc<Self>) {
        loop {
            // Wait until a job is enqueued.
            let mut rx = {
                let inner = self.inner.lock().await;
                inner.job_tx.subscribe()
            };
            let _ = rx.changed().await;

            loop {
                let job = {
                    let mut inner = self.inner.lock().await;
                    inner.queue.pop_front()
                };
                let job = match job {
                    None => break,
                    Some(j) => j,
                };

                // Create the shared PID slot.
                let pid_slot: Arc<Mutex<Option<u32>>> = Arc::new(Mutex::new(None));
                let cancel_notify = Arc::clone(&job.cancel_notify);

                // Mark as running.
                {
                    let mut inner = self.inner.lock().await;
                    inner.running = Some(RunningJob {
                        test_id: job.test_id.clone(),
                        workspace: job.workspace.clone(),
                        pid: Arc::clone(&pid_slot),
                        cancel_notify: Arc::clone(&cancel_notify),
                    });
                    Self::broadcast_positions_locked(&inner.queue);
                }

                let _ = job.response_tx.send(ServerMessage::Running).await;

                let runner = JobRunner::new(&self.config, &job);
                let (exit_code, outcome) = runner
                    .run(&job.response_tx, &pid_slot, &cancel_notify)
                    .await;

                let test_id = job.test_id.clone();
                let _ = job
                    .response_tx
                    .send(ServerMessage::Done {
                        exit_code,
                        test_id: test_id.clone(),
                        outcome: Some(outcome),
                    })
                    .await;

                // Clear running state.
                {
                    let mut inner = self.inner.lock().await;
                    inner.running = None;
                }

                info!("job {} finished with exit_code {}", test_id, exit_code);
            }
        }
    }

    fn broadcast_positions_locked(queue: &VecDeque<PendingJob>) {
        for (i, job) in queue.iter().enumerate() {
            let _ = job
                .response_tx
                .try_send(ServerMessage::Position { position: i + 1 });
        }
    }

    // -----------------------------------------------------------------------
    // Client handler
    // -----------------------------------------------------------------------

    pub async fn handle_client(self: &Arc<Self>, mut stream: UnixStream) -> Result<()> {
        let msg: ClientMessage = read_message(&mut stream).await?;
        match msg {
            ClientMessage::Enqueue {
                workspace,
                runs,
                max_branches,
                timeout,
                seed,
                fail_fast_on_divergence,
                verbose,
            } => {
                self.handle_enqueue(
                    &mut stream,
                    workspace,
                    runs,
                    max_branches,
                    timeout,
                    seed,
                    fail_fast_on_divergence,
                    verbose,
                )
                .await
            }
            ClientMessage::QueryQueue => self.handle_query_queue(&mut stream).await,
            ClientMessage::Cancel { test_id } => self.handle_cancel(&mut stream, test_id).await,
            ClientMessage::CancelConfirmed { test_id } => {
                self.handle_cancel_confirmed(&mut stream, test_id).await
            }
            ClientMessage::Push { workspace } => {
                self.handle_push_check(&mut stream, workspace).await
            }
            ClientMessage::Status => self.handle_status(&mut stream).await,
            ClientMessage::Build { workspace } => self.handle_build(&mut stream, workspace).await,
            ClientMessage::Debug {
                workspace,
                command,
                stop,
            } => {
                self.handle_debug(&mut stream, workspace, command, stop)
                    .await
            }
            ClientMessage::Clean { confirmed } => self.handle_clean(&mut stream, confirmed).await,
            ClientMessage::DirectorRequest { request } => {
                match self.director.handle_request(&mut stream, request).await {
                    Ok(()) => Ok(()),
                    Err(err) => {
                        write_message(
                            &mut stream,
                            &ServerMessage::Error {
                                message: format_error_chain(&err),
                            },
                        )
                        .await?;
                        Ok(())
                    }
                }
            }
        }
    }

    // --- Enqueue ---

    async fn handle_enqueue(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        workspace: String,
        runs: Option<u32>,
        max_branches: Option<String>,
        timeout: Option<u64>,
        seed: Option<String>,
        fail_fast_on_divergence: Option<bool>,
        verbose: Option<bool>,
    ) -> Result<()> {
        let test_id = Uuid::new_v4().simple().to_string()[..8].to_string();
        let (tx, mut rx) = mpsc::channel::<ServerMessage>(64);
        let cancel_notify = Arc::new(Notify::new());

        let runs = runs.unwrap_or(self.config.test.runs);
        let max_branches = max_branches.unwrap_or_else(|| self.config.test.max_branches.clone());
        let timeout = timeout.unwrap_or(self.config.test.timeout);
        let seed = seed.unwrap_or_else(|| "0".to_string());
        let fail_fast_on_divergence = fail_fast_on_divergence.unwrap_or(false);
        let verbose = verbose.unwrap_or(false);

        {
            let inner = self.inner.lock().await;
            if inner.debug.is_some() {
                drop(inner);
                write_message(
                    stream,
                    &ServerMessage::Error {
                        message: "test refused: a debug session is currently active".into(),
                    },
                )
                .await?;
                return Ok(());
            }
        }

        let position = {
            let mut inner = self.inner.lock().await;
            inner.queue.push_back(PendingJob {
                test_id: test_id.clone(),
                workspace: workspace.clone(),
                runs,
                fail_fast_on_divergence,
                max_branches,
                seed,
                verbose,
                timeout,
                queued_at: Utc::now(),
                response_tx: tx,
                cancel_notify,
            });
            let pos = inner.queue.len();
            let _ = inner.job_tx.send(());
            pos
        };

        write_message(
            stream,
            &ServerMessage::Queued {
                position,
                test_id: test_id.clone(),
            },
        )
        .await?;

        // Relay all messages from the job back to this client.
        while let Some(msg) = rx.recv().await {
            write_message(stream, &msg).await?;
            if matches!(
                msg,
                ServerMessage::Done { .. } | ServerMessage::Error { .. }
            ) {
                break;
            }
        }
        Ok(())
    }

    // --- QueryQueue ---

    async fn handle_query_queue(self: &Arc<Self>, stream: &mut UnixStream) -> Result<()> {
        let inner = self.inner.lock().await;
        let mut jobs: Vec<QueueEntry> = Vec::new();

        if let Some(ref r) = inner.running {
            jobs.push(QueueEntry {
                test_id: r.test_id.clone(),
                workspace: r.workspace.clone(),
                queued_at: Utc::now(),
                state: JobState::Running,
            });
        }
        for job in &inner.queue {
            jobs.push(QueueEntry {
                test_id: job.test_id.clone(),
                workspace: job.workspace.clone(),
                queued_at: job.queued_at,
                state: JobState::Queued,
            });
        }
        write_message(stream, &ServerMessage::QueueStatus { jobs }).await
    }

    // --- Cancel (leg 1): identify the target and send CancelConfirm ---

    async fn handle_cancel(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        test_id: Option<String>,
    ) -> Result<()> {
        let inner = self.inner.lock().await;

        let target = match &test_id {
            Some(id) => id.clone(),
            None => match &inner.running {
                Some(r) => r.test_id.clone(),
                None => match inner.queue.front() {
                    Some(j) => j.test_id.clone(),
                    None => {
                        write_message(
                            stream,
                            &ServerMessage::Error {
                                message: "no job to cancel".into(),
                            },
                        )
                        .await?;
                        return Ok(());
                    }
                },
            },
        };

        let exists = inner
            .running
            .as_ref()
            .map(|r| r.test_id == target)
            .unwrap_or(false)
            || inner.queue.iter().any(|j| j.test_id == target);

        if !exists {
            write_message(
                stream,
                &ServerMessage::Error {
                    message: format!("test_id {} not found in queue", target),
                },
            )
            .await?;
            return Ok(());
        }

        write_message(stream, &ServerMessage::CancelConfirm { test_id: target }).await
    }

    // --- Cancel (leg 2): client confirmed, do the actual cancellation ---

    async fn handle_cancel_confirmed(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        test_id: String,
    ) -> Result<()> {
        let mut inner = self.inner.lock().await;

        if let Some(pos) = inner.queue.iter().position(|j| j.test_id == test_id) {
            inner.queue.remove(pos);
            Self::broadcast_positions_locked(&inner.queue);
            info!("cancelled queued job {}", test_id);

            self.mark_log_cancelled(&test_id);
            return write_message(stream, &ServerMessage::CancelDone { test_id }).await;
        }

        if let Some(ref running) = inner.running
            && running.test_id == test_id
        {
            let pid_slot = Arc::clone(&running.pid);
            let cancel_notify = Arc::clone(&running.cancel_notify);

            inner.running = None;
            drop(inner);

            cancel_notify.notify_one();

            if let Ok(guard) = pid_slot.lock()
                && let Some(pid) = *guard
            {
                info!("sending SIGKILL to pid {} for job {}", pid, test_id);
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
            }
            self.mark_log_cancelled(&test_id);
            return write_message(stream, &ServerMessage::CancelDone { test_id }).await;
        }

        write_message(
            stream,
            &ServerMessage::Error {
                message: format!("test_id {} not found", test_id),
            },
        )
        .await
    }

    fn mark_log_cancelled(&self, test_id: &str) {
        let meta_path = crate::runner::meta_path(test_id);
        if let Ok(data) = std::fs::read_to_string(&meta_path)
            && let Ok(mut meta) = serde_json::from_str::<RunMetadata>(&data)
        {
            meta.outcome = RunOutcome::Cancelled;
            meta.stopped_early = true;
            meta.stop_reason = Some(dhv_common::protocol::TestStopReason::Cancelled);
            meta.finished_at = Some(Utc::now());
            if let Ok(json) = serde_json::to_string_pretty(&meta) {
                let _ = std::fs::write(&meta_path, json);
            }
        }
    }

    // --- Push check ---

    async fn handle_push_check(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        workspace: String,
    ) -> Result<()> {
        let inner = self.inner.lock().await;

        let blocked = inner
            .running
            .as_ref()
            .map(|r| r.workspace == workspace)
            .unwrap_or(false)
            || inner.queue.iter().any(|j| j.workspace == workspace)
            || inner
                .debug
                .as_ref()
                .map(|s| s.workspace() == workspace)
                .unwrap_or(false);

        if blocked {
            write_message(
                stream,
                &ServerMessage::PushBlocked {
                    reason: "tests or debug session active for this workspace".into(),
                },
            )
            .await
        } else {
            write_message(stream, &ServerMessage::PushAllowed).await
        }
    }

    // --- Status ---

    async fn handle_status(self: &Arc<Self>, stream: &mut UnixStream) -> Result<()> {
        use dhv_common::protocol::StatusInfo;

        let bhyve_procs = collect_command_lines("ps", &["ax", "-o", "pid,command"])
            .into_iter()
            .filter(|l| l.contains("bhyve"))
            .collect();

        let info = StatusInfo {
            bhyve_procs,
            vmm_devices: collect_dir_entries("/dev/vmm"),
            tap_interfaces: collect_command_lines("ifconfig", &["-l"])
                .into_iter()
                .flat_map(|l| {
                    l.split_whitespace()
                        .filter(|s| s.starts_with("tap"))
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .collect(),
            loaded_module: crate::cleanup::loaded_vmm_module(),
        };

        write_message(stream, &ServerMessage::StatusReport(info)).await
    }

    async fn handle_build(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        workspace: String,
    ) -> Result<()> {
        {
            let inner = self.inner.lock().await;
            let blocked = inner
                .running
                .as_ref()
                .map(|r| r.workspace == workspace)
                .unwrap_or(false)
                || inner.queue.iter().any(|j| j.workspace == workspace)
                || inner
                    .debug
                    .as_ref()
                    .map(|s| s.workspace() == workspace)
                    .unwrap_or(false);
            if blocked {
                return write_message(
                    stream,
                    &ServerMessage::Error {
                        message: "build refused: tests or debug session active for this workspace"
                            .into(),
                    },
                )
                .await;
            }
        }

        let (tx, mut rx) = mpsc::channel::<ServerMessage>(64);

        let job = PendingJob {
            test_id: format!("build-{}", Uuid::new_v4().simple()),
            workspace,
            runs: 1,
            fail_fast_on_divergence: false,
            max_branches: self.config.test.max_branches.clone(),
            seed: "0".to_string(),
            verbose: false,
            timeout: self.config.test.timeout,
            queued_at: Utc::now(),
            response_tx: tx,
            cancel_notify: Arc::new(Notify::new()),
        };

        let runner = JobRunner::new(&self.config, &job);
        let response_tx = job.response_tx.clone();
        let mut build_fut = std::pin::pin!(runner.build_only(&response_tx));
        let mut exit_code = 1;

        loop {
            tokio::select! {
                code = &mut build_fut => {
                    exit_code = code;
                    while let Ok(msg) = rx.try_recv() {
                        let _ = write_message(stream, &msg).await;
                    }
                    break;
                }
                msg_opt = rx.recv() => {
                    match msg_opt {
                        Some(msg) => {
                            if write_message(stream, &msg).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }
        }

        if exit_code == 0 {
            write_message(stream, &ServerMessage::BuildDone).await
        } else {
            write_message(
                stream,
                &ServerMessage::Error {
                    message: "build failed".into(),
                },
            )
            .await
        }
    }

    async fn handle_debug(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        workspace: String,
        command: Option<String>,
        stop: bool,
    ) -> Result<()> {
        if stop {
            let mut session = {
                let mut inner = self.inner.lock().await;
                match inner.debug.take() {
                    Some(session) if session.workspace() == workspace => session,
                    Some(session) => {
                        inner.debug = Some(session);
                        return write_message(
                            stream,
                            &ServerMessage::Error {
                                message:
                                    "debug stop refused: another workspace owns the active session"
                                        .into(),
                            },
                        )
                        .await;
                    }
                    None => return write_message(stream, &ServerMessage::DebugStopped).await,
                }
            };
            session.stop().await?;
            return write_message(stream, &ServerMessage::DebugStopped).await;
        }

        {
            let inner = self.inner.lock().await;
            if inner.running.is_some() || !inner.queue.is_empty() {
                return write_message(
                    stream,
                    &ServerMessage::Error {
                        message: "debug refused: a test job is queued or running".into(),
                    },
                )
                .await;
            }
        }

        let maybe_existing = {
            let mut inner = self.inner.lock().await;
            inner.debug.take()
        };

        if let Some(mut session) = maybe_existing {
            if session.workspace() != workspace {
                let mut inner = self.inner.lock().await;
                inner.debug = Some(session);
                drop(inner);
                return write_message(
                    stream,
                    &ServerMessage::Error {
                        message: "debug refused: another workspace owns the active session".into(),
                    },
                )
                .await;
            }

            if !session.is_alive().await? {
                let _ = session.stop().await;
                return write_message(
                    stream,
                    &ServerMessage::Error {
                        message: "stale debug session was discarded; retry debug".into(),
                    },
                )
                .await;
            } else if let Some(command) = command {
                match session.run_command(&command).await {
                    Ok((exit_code, output)) => {
                        let mut inner = self.inner.lock().await;
                        inner.debug = Some(session);
                        drop(inner);
                        if !output.is_empty() {
                            write_message(
                                stream,
                                &ServerMessage::Output {
                                    stream: Stream::Stdout,
                                    data: output,
                                },
                            )
                            .await?;
                        }
                        return write_message(
                            stream,
                            &ServerMessage::DebugCommandDone { exit_code },
                        )
                        .await;
                    }
                    Err(e) => {
                        let _ = session.stop().await;
                        return write_message(
                            stream,
                            &ServerMessage::Error {
                                message: e.to_string(),
                            },
                        )
                        .await;
                    }
                }
            } else {
                let mut inner = self.inner.lock().await;
                inner.debug = Some(session);
                drop(inner);
                return write_message(stream, &ServerMessage::DebugReady).await;
            }
        }

        let (tx, mut rx) = mpsc::channel::<ServerMessage>(64);
        let job = PendingJob {
            test_id: format!("debug-{}", Uuid::new_v4().simple()),
            workspace: workspace.clone(),
            runs: 1,
            fail_fast_on_divergence: false,
            max_branches: self.config.test.max_branches.clone(),
            seed: "0".to_string(),
            verbose: false,
            timeout: self.config.test.timeout,
            queued_at: Utc::now(),
            response_tx: tx,
            cancel_notify: Arc::new(Notify::new()),
        };
        let response_tx = job.response_tx.clone();
        let daemon_config = self.config.clone();
        let workspace_for_start = workspace.clone();
        let response_tx_for_start = response_tx.clone();
        let start_task = tokio::spawn(async move {
            let runner = JobRunner::new(&daemon_config, &job);
            let (workspace_path, build_path, _module_path) =
                match runner.prepare_runtime(&response_tx_for_start).await {
                    (Ok(workspace_path), Ok(build_path), Ok(module_path)) => {
                        (workspace_path, build_path, module_path)
                    }
                    _ => {
                        return Err(anyhow::anyhow!("debug build/runtime preparation failed"));
                    }
                };

            DebugSession::start(
                &daemon_config,
                &workspace_for_start,
                &build_path,
                &workspace_path,
                &response_tx_for_start,
            )
            .await
        });
        drop(response_tx);

        let session = {
            let mut start_task = std::pin::pin!(start_task);
            loop {
                tokio::select! {
                    result = &mut start_task => {
                        while let Ok(msg) = rx.try_recv() {
                            write_message(stream, &msg).await?;
                        }
                        match result {
                            Ok(Ok(session)) => break session,
                            Ok(Err(e)) => {
                                return write_message(
                                    stream,
                                    &ServerMessage::Error {
                                        message: e.to_string(),
                                    },
                                )
                                .await;
                            }
                            Err(e) => {
                                return write_message(
                                    stream,
                                    &ServerMessage::Error {
                                        message: format!("debug startup task failed: {}", e),
                                    },
                                )
                                .await;
                            }
                        }
                    }
                    maybe_msg = rx.recv() => {
                        match maybe_msg {
                            Some(msg) => write_message(stream, &msg).await?,
                            None => {
                                return write_message(
                                    stream,
                                    &ServerMessage::Error {
                                        message: "debug startup channel closed unexpectedly".into(),
                                    },
                                )
                                .await;
                            }
                        }
                    }
                }
            }
        };

        let mut inner = self.inner.lock().await;
        inner.debug = Some(session);
        drop(inner);

        if let Some(command) = command {
            let mut session = {
                let mut inner = self.inner.lock().await;
                inner.debug.take().expect("debug session just created")
            };
            match session.run_command(&command).await {
                Ok((exit_code, output)) => {
                    let mut inner = self.inner.lock().await;
                    inner.debug = Some(session);
                    drop(inner);
                    if !output.is_empty() {
                        write_message(
                            stream,
                            &ServerMessage::Output {
                                stream: Stream::Stdout,
                                data: output,
                            },
                        )
                        .await?;
                    }
                    return write_message(stream, &ServerMessage::DebugCommandDone { exit_code })
                        .await;
                }
                Err(e) => {
                    let _ = session.stop().await;
                    return write_message(
                        stream,
                        &ServerMessage::Error {
                            message: e.to_string(),
                        },
                    )
                    .await;
                }
            }
        }

        write_message(stream, &ServerMessage::DebugReady).await
    }

    // --- Clean ---

    async fn handle_clean(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        confirmed: bool,
    ) -> Result<()> {
        if !confirmed {
            return write_message(
                stream,
                &ServerMessage::Error {
                    message: "clean requires confirmation".into(),
                },
            )
            .await;
        }

        let inner = self.inner.lock().await;
        if inner.running.is_some() {
            return write_message(
                stream,
                &ServerMessage::Error {
                    message: "cleanup refused: a test job is currently running".into(),
                },
            )
            .await;
        }
        if inner.debug.is_some() {
            return write_message(
                stream,
                &ServerMessage::Error {
                    message: "cleanup refused: a debug session is currently active".into(),
                },
            )
            .await;
        }
        drop(inner);

        let _ = crate::cleanup::full_sweep(None);
        write_message(stream, &ServerMessage::CleanDone).await
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn collect_command_lines(cmd: &str, args: &[&str]) -> Vec<String> {
    std::process::Command::new(cmd)
        .args(args)
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn collect_dir_entries(path: &str) -> Vec<String> {
    std::fs::read_dir(path)
        .ok()
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}
