use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::director::{DirectorRequest, DirectorResponse};

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// Messages sent from the `dhv` client to `dhvd`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Request to run tests for `workspace`.
    Enqueue {
        workspace: String,
        runs: Option<u32>,
        max_branches: Option<String>,
        /// Per-run timeout in seconds; `None` uses the daemon's configured default.
        timeout: Option<u64>,
        /// Deterministic guest seed. Decimal string normalized by the client.
        seed: Option<String>,
        /// Whether the daemon should stop remaining runs on first detected divergence.
        fail_fast_on_divergence: Option<bool>,
        /// Whether to emit verbose debug output while running tests.
        verbose: Option<bool>,
    },
    /// Ask for the current queue snapshot.
    QueryQueue,
    /// First leg of cancel: ask the daemon to identify the job to cancel.
    /// `None` means "cancel my own job".
    Cancel { test_id: Option<String> },
    /// Second leg of cancel: client confirms after receiving `CancelConfirm`.
    CancelConfirmed { test_id: String },
    /// Check whether a push is allowed before rsync.
    Push { workspace: String },
    /// Query server status (bhyve procs, vmm devices, tap interfaces).
    Status,
    /// Trigger a cleanup sweep (rejected if a job is running).
    /// `confirmed` must be true; the client asks interactively before sending.
    Clean { confirmed: bool },
    /// Trigger an incremental build of vmm.ko and bhyve for `workspace`.
    Build { workspace: String },
    /// Start, reuse, stop, or execute a command in a debug VM session.
    Debug {
        workspace: String,
        command: Option<String>,
        stop: bool,
    },
    /// Send a transport-neutral director API request.
    DirectorRequest { request: DirectorRequest },
}

/// Messages sent from `dhvd` back to the `dhv` client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Job accepted; tells the client its position and assigned test_id.
    Queued { position: usize, test_id: String },
    /// Periodic queue position update as jobs ahead drain.
    Position { position: usize },
    /// The client's job is now running.
    Running,
    /// A chunk of stdout/stderr from the running job.
    Output { stream: Stream, data: String },
    /// Job finished.
    Done {
        exit_code: i32,
        test_id: String,
        #[serde(default)]
        outcome: Option<RunOutcome>,
    },
    /// Response to `QueryQueue`.
    QueueStatus { jobs: Vec<QueueEntry> },
    /// Push is safe to proceed.
    PushAllowed,
    /// Push is blocked; `reason` explains why.
    PushBlocked { reason: String },
    /// Daemon echoes back the test_id — client must reply with `CancelConfirmed`.
    CancelConfirm { test_id: String },
    /// Cancel was completed successfully.
    CancelDone { test_id: String },
    /// Generic error.
    Error { message: String },
    /// Response to `Status` query.
    StatusReport(StatusInfo),
    /// Cleanup sweep completed.
    CleanDone,
    /// Build completed successfully.
    BuildDone,
    /// Debug VM session is ready to accept commands.
    DebugReady,
    /// Result of running a command in the debug VM.
    DebugCommandDone { exit_code: i32 },
    /// Debug VM session stopped.
    DebugStopped,
    /// Response from the director service area.
    DirectorResponse { response: DirectorResponse },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueEntry {
    pub test_id: String,
    pub workspace: String,
    pub queued_at: DateTime<Utc>,
    pub state: JobState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusInfo {
    pub bhyve_procs: Vec<String>,
    pub vmm_devices: Vec<String>,
    pub tap_interfaces: Vec<String>,
    pub loaded_module: Option<LoadedModule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedModule {
    pub path: String,
    pub sha256: String,
    pub workspace: Option<String>,
}

// ---------------------------------------------------------------------------
// Structured run metadata (written by dhvd, read by test analysis commands)
// ---------------------------------------------------------------------------

/// JSON file written to `<workspace>/logs/<test_id>.json` by dhvd.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunMetadata {
    pub test_id: String,
    pub workspace: String,
    pub runs: u32,
    pub max_branches: String,
    #[serde(default = "default_seed")]
    pub seed: String,
    #[serde(default)]
    pub completed_runs: u32,
    #[serde(default)]
    pub fail_fast_on_divergence: bool,
    #[serde(default)]
    pub stopped_early: bool,
    #[serde(default)]
    pub stop_reason: Option<TestStopReason>,

    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i32>,
    /// SHA-256 of vmm.ko as loaded for this run.
    pub module_sha256: Option<String>,
    /// Absolute path of vmm.ko that was loaded.
    pub module_path: Option<String>,
    #[serde(default = "default_run_outcome")]
    pub outcome: RunOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    /// All runs matched.
    Pass,
    /// Runs diverged or test script exited non-zero.
    Fail,
    /// Killed by watchdog.
    Timeout,
    /// Build step failed before tests ran.
    BuildFailed,
    /// Job was cancelled.
    Cancelled,
    /// Still running (metadata written at start).
    Running,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestStopReason {
    DivergenceDetected,
    Cancelled,
}

fn default_run_outcome() -> RunOutcome {
    RunOutcome::Running
}

fn default_seed() -> String {
    "0".to_string()
}

// ---------------------------------------------------------------------------
// Framing: length-prefixed JSON
// ---------------------------------------------------------------------------

/// Write a single message as a length-prefixed JSON frame.
///
/// Wire format: `u32` big-endian byte length, then UTF-8 JSON body.
pub async fn write_message<W, M>(writer: &mut W, msg: &M) -> Result<()>
where
    W: AsyncWrite + Unpin,
    M: Serialize,
{
    let json = serde_json::to_vec(msg)?;
    let len = json.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&json).await?;
    Ok(())
}

/// Read a single length-prefixed JSON frame.
pub async fn read_message<R, M>(reader: &mut R) -> Result<M>
where
    R: AsyncRead + Unpin,
    M: for<'de> Deserialize<'de>,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;
    let msg = serde_json::from_slice(&body)?;
    Ok(msg)
}
