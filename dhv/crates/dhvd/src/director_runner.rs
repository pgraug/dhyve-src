#[cfg(target_os = "freebsd")]
use std::ffi::CString;
#[cfg(target_os = "freebsd")]
use std::os::fd::{AsRawFd, IntoRawFd};
#[cfg(target_os = "freebsd")]
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use dhv_common::config::{Config, GuestMode};
use dhv_common::director::{
    DirectorArtifact, DirectorEventKind, DirectorSession, DirectorSessionSource, DirectorSnapshot,
    DirectorSnapshotStop,
};
use dhv_common::protocol::ServerMessage;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, unix::OwnedWriteHalf};
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc};
use tokio::time::sleep;
use tokio::time::timeout;
use tracing::warn;

use crate::director::DirectorService;
use crate::queue::PendingJob;
use crate::runner::JobRunner;

enum DirectorBootSource {
    Artifact(DirectorArtifact),
    Snapshot {
        snapshot: DirectorSnapshot,
        artifact: DirectorArtifact,
    },
}

const DIRECTOR_VM_MEM: &str = "4096M";
const DIRECTOR_VM_CPUS: &str = "1";
const DIRECTOR_GUEST_UUID: &str = "9a1983b1-8f4e-5c2a-9c43-8f7e12d4b6a1";
const DIRECTOR_LOG_MASK: u32 = 0;
const DIRECTOR_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const DIRECTOR_RESTORE_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_CMDLINE: &str = concat!(
    "console=ttyS0,115200n8 ",
    "earlyprintk=serial ",
    "random.trust_cpu=off ",
    "random.trust_bootloader=off ",
    "tsc=reliable ",
    "nokaslr ",
    "lpj=8000000 ",
    "noapictimer",
);

const DIRECTOR_RUNTIME_MAGIC: u32 = 0x4452_5631;
const DIRECTOR_RUNTIME_VERSION: u16 = 1;
const DIRECTOR_WIRE_READY: u16 = 1;
const DIRECTOR_WIRE_STOPPED: u16 = 2;
const DIRECTOR_WIRE_RESUME: u16 = 3;
const DIRECTOR_WIRE_SHUTDOWN: u16 = 4;
const DIRECTOR_WIRE_PAUSE: u16 = 5;
const DIRECTOR_WIRE_MSG_SIZE: usize = 72;
#[derive(Clone)]
pub struct DirectorRuntimeHandle {
    pub command_stream: Arc<AsyncMutex<OwnedWriteHalf>>,
}

struct DirectorWireMsg {
    msg_type: u16,
    stop_seq: u64,
    branch_count: u64,
    vtime_ns: u64,
    probe_id: u64,
    arg0: u64,
    arg1: u64,
    arg2: u64,
}

pub async fn start(
    service: Arc<DirectorService>,
    config: Config,
    session: DirectorSession,
) -> Result<DirectorRuntimeHandle> {
    let boot_source = match &session.source {
        DirectorSessionSource::Artifact { artifact_id } => DirectorBootSource::Artifact(
            resolve_artifact(
                service.as_ref(),
                artifact_id,
                &format!("artifact {}", artifact_id),
            )
            .await?,
        ),
        DirectorSessionSource::Snapshot { snapshot_id } => {
            let snapshot = service
                .get_snapshot(snapshot_id)
                .await?
                .ok_or_else(|| anyhow::anyhow!("director snapshot {} not found", snapshot_id))?;
            let artifact = resolve_snapshot_artifact(service.as_ref(), snapshot_id).await?;
            DirectorBootSource::Snapshot { snapshot, artifact }
        }
    };

    let (_workspace_path, build_path, _module_path) = prepare_runtime(&config, &session).await?;
    let control_path = format!("/tmp/dhvd/director-{}.sock", session.session_id);
    let _ = std::fs::remove_file(&control_path);
    let listener = UnixListener::bind(&control_path)
        .with_context(|| format!("binding director control socket {}", control_path))?;

    let startup_timeout = startup_timeout_for(&boot_source);
    let job_dir = crate::runner::job_dir(&format!("director-{}", session.session_id));
    let mut child = spawn_bhyve(&config, &session, &build_path, &boot_source, &control_path)
        .await
        .context("spawning director bhyve runtime")?;

    let (stream, _) = match timeout(startup_timeout, async {
        tokio::select! {
            conn = listener.accept() => {
                conn.with_context(|| {
                    format!(
                        "accepting director runtime control connection {}",
                        control_path
                    )
                })
            }
            status = child.wait() => {
                let status = status.context("waiting for director bhyve runtime exit during startup")?;
                bail!(
                    "director bhyve runtime exited before connecting control socket: status={} stdout={} stderr={}",
                    status,
                    format!("{}/bhyve.stdout.log", job_dir),
                    format!("{}/bhyve.stderr.log", job_dir)
                );
            }
        }
    }).await {
        Ok(Ok(conn)) => conn,
        Ok(Err(e)) => {
            let _ = child.kill().await;
            let _ = std::fs::remove_file(&control_path);
            return Err(e);
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = std::fs::remove_file(&control_path);
            bail!(
                "timed out after {:?} waiting for director runtime control connection: stdout={} stderr={}",
                startup_timeout,
                format!("{}/bhyve.stdout.log", job_dir),
                format!("{}/bhyve.stderr.log", job_dir)
            );
        }
    };
    let _ = std::fs::remove_file(&control_path);

    let (mut read_half, write_half) = stream.into_split();
    let command_stream = Arc::new(AsyncMutex::new(write_half));
    let command_stream_for_task = Arc::clone(&command_stream);
    let service_for_task = Arc::clone(&service);
    let session_for_task = session.clone();
    let child = Arc::new(AsyncMutex::new(child));
    let child_for_wait = Arc::clone(&child);
    let child_for_kill = Arc::clone(&child);

    tokio::spawn(async move {
        let mut wait_task = Box::pin(tokio::spawn(async move {
            let mut child = child_for_wait.lock().await;
            child.wait().await
        }));
        loop {
            tokio::select! {
                status = &mut wait_task => {
                    match status {
                        Ok(Ok(_)) => {
                            service_for_task.runtime_exited(&session_for_task.session_id).await;
                        }
                        Ok(Err(e)) => {
                            warn!("director session {} wait failed: {}", session_for_task.session_id, e);
                            service_for_task.runtime_exited(&session_for_task.session_id).await;
                        }
                        Err(e) => {
                            warn!("director session {} wait task failed: {}", session_for_task.session_id, e);
                            service_for_task.runtime_exited(&session_for_task.session_id).await;
                        }
                    }
                    break;
                }
                msg = read_wire_msg(&mut read_half) => {
                    match msg {
                        Ok(msg) => {
                            let kind = match msg.msg_type {
                                DIRECTOR_WIRE_READY => DirectorEventKind::Ready,
                                DIRECTOR_WIRE_STOPPED => DirectorEventKind::Stopped,
                                other => {
                                    warn!("director session {} unknown wire event {}", session_for_task.session_id, other);
                                    continue;
                                }
                            };
                            service_for_task.runtime_stopped(
                                &session_for_task.session_id,
                                kind,
                                msg.stop_seq,
                                msg.branch_count,
                                msg.vtime_ns,
                                msg.probe_id,
                                msg.arg0,
                                msg.arg1,
                                msg.arg2,
                            ).await;

                            let queued_resume_plan = if matches!(kind, DirectorEventKind::Ready) {
                                service_for_task
                                    .take_resume_at_ready_plan(&session_for_task.session_id)
                                    .await
                            } else {
                                None
                            };
                            let queued_resume_at_ready = queued_resume_plan.is_some();
                            let (queued_target_branch_count, queued_target_probe_id) =
                                queued_resume_plan.unwrap_or((None, None));

                            let pause_on_ready = service_for_task
                                .get_session(&session_for_task.session_id)
                                .await
                                .map(|session| session.policy.pause_on_ready)
                                .unwrap_or(session_for_task.policy.pause_on_ready);

                            if matches!(kind, DirectorEventKind::Ready)
                                && (!pause_on_ready || queued_resume_at_ready)
                            {
                                if let Err(e) = send_command(
                                    &command_stream_for_task,
                                    DIRECTOR_WIRE_RESUME,
                                    msg.stop_seq,
                                    queued_target_branch_count,
                                    queued_target_probe_id,
                                )
                                .await
                                {
                                    warn!("director session {} auto-resume failed: {}", session_for_task.session_id, e);
                                    service_for_task.runtime_exited(&session_for_task.session_id).await;
                                    break;
                                }
                                service_for_task
                                    .runtime_resumed(
                                        &session_for_task.session_id,
                                        queued_target_branch_count,
                                        queued_target_probe_id,
                                    )
                                    .await;
                            }
                        }
                        Err(e) => {
                            warn!("director session {} control read failed: {}", session_for_task.session_id, e);
                            let mut child = child_for_kill.lock().await;
                            let _ = child.kill().await;
                            service_for_task.runtime_exited(&session_for_task.session_id).await;
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok(DirectorRuntimeHandle { command_stream })
}

async fn resolve_artifact(
    service: &DirectorService,
    artifact_id: &str,
    context: &str,
) -> Result<DirectorArtifact> {
    service
        .get_artifact(artifact_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("{} artifact {} not found", context, artifact_id))
}

async fn resolve_snapshot_artifact(
    service: &DirectorService,
    snapshot_id: &str,
) -> Result<DirectorArtifact> {
    let mut current_snapshot_id = snapshot_id.to_string();

    loop {
        let snapshot = service
            .get_snapshot(&current_snapshot_id)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!("director snapshot {} not found", current_snapshot_id)
            })?;
        let source_session = service
            .get_session(&snapshot.session_id)
            .await
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "director snapshot {} source session {} not found",
                    current_snapshot_id,
                    snapshot.session_id
                )
            })?;

        match &source_session.source {
            DirectorSessionSource::Artifact { artifact_id } => {
                return resolve_artifact(
                    service,
                    artifact_id,
                    &format!("director snapshot {} source", current_snapshot_id),
                )
                .await;
            }
            DirectorSessionSource::Snapshot { snapshot_id } => {
                current_snapshot_id = snapshot_id.clone();
            }
        }
    }
}

fn startup_timeout_for(boot_source: &DirectorBootSource) -> Duration {
    match boot_source {
        DirectorBootSource::Artifact(_) => DIRECTOR_STARTUP_TIMEOUT,
        DirectorBootSource::Snapshot { .. } => DIRECTOR_RESTORE_STARTUP_TIMEOUT,
    }
}

pub async fn send_resume(
    handle: &DirectorRuntimeHandle,
    stop_seq: u64,
    target_branch_count: Option<u64>,
    target_probe_id: Option<u64>,
) -> Result<()> {
    send_command(
        &handle.command_stream,
        DIRECTOR_WIRE_RESUME,
        stop_seq,
        target_branch_count,
        target_probe_id,
    )
    .await
}

pub async fn send_shutdown(handle: &DirectorRuntimeHandle) -> Result<()> {
    send_command(
        &handle.command_stream,
        DIRECTOR_WIRE_SHUTDOWN,
        0,
        None,
        None,
    )
    .await
}

pub async fn send_pause(handle: &DirectorRuntimeHandle) -> Result<()> {
    send_command(&handle.command_stream, DIRECTOR_WIRE_PAUSE, 0, None, None).await
}

pub async fn create_snapshot(
    config: &Config,
    session: &DirectorSession,
    name: Option<String>,
    stop: Option<DirectorSnapshotStop>,
    execution_node_id: Option<String>,
) -> Result<DirectorSnapshot> {
    let snapshot_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let snapshot_dir = format!(
        "{}/{}/director-snapshots/{}",
        config.server.base_path, session.workspace, session.session_id
    );
    std::fs::create_dir_all(&snapshot_dir)
        .with_context(|| format!("creating snapshot directory {}", snapshot_dir))?;
    let snapshot_path = format!("{}/snapshot-{}", snapshot_dir, snapshot_id);

    checkpoint_vm(&session.vm_id, Path::new(&snapshot_path)).context("requesting vm checkpoint")?;
    wait_for_snapshot_files(Path::new(&snapshot_path))
        .await
        .with_context(|| format!("waiting for snapshot files for {}", snapshot_path))?;

    Ok(DirectorSnapshot {
        snapshot_id,
        session_id: session.session_id.clone(),
        workspace: session.workspace.clone(),
        vm_id: session.vm_id.clone(),
        name,
        path: snapshot_path,
        execution_node_id,
        replay_action_id: session.replay_action_id.clone(),
        stop,
        created_at: Utc::now(),
    })
}

#[cfg(target_os = "freebsd")]
fn checkpoint_vm(vm_id: &str, snapshot_path: &Path) -> Result<()> {
    let socket_path = PathBuf::from("/var/run/bhyve").join(vm_id);
    let stream = StdUnixStream::connect(&socket_path)
        .with_context(|| format!("connecting to checkpoint socket {}", socket_path.display()))?;
    let snapshot_dir = snapshot_path
        .parent()
        .context("snapshot path has no parent directory")?;
    let snapshot_file = snapshot_path
        .file_name()
        .and_then(|name| name.to_str())
        .context("snapshot path has invalid file name")?;
    let dir = std::fs::File::open(snapshot_dir)
        .with_context(|| format!("opening snapshot directory {}", snapshot_dir.display()))?;

    let cmd_key = CString::new("cmd")?;
    let cmd_val = CString::new("checkpoint")?;
    let filename_key = CString::new("filename")?;
    let filename_val = CString::new(snapshot_file)?;
    let suspend_key = CString::new("suspend")?;
    let fddir_key = CString::new("fddir")?;
    let dir_fd = dir.into_raw_fd();

    let nvl = unsafe { nvlist_create(0) };
    if nvl.is_null() {
        bail!("nvlist_create returned null");
    }
    let guard = NvlistGuard(nvl);
    unsafe {
        nvlist_add_string(guard.0, cmd_key.as_ptr(), cmd_val.as_ptr());
        nvlist_add_string(guard.0, filename_key.as_ptr(), filename_val.as_ptr());
        nvlist_add_bool(guard.0, suspend_key.as_ptr(), false);
        nvlist_move_descriptor(guard.0, fddir_key.as_ptr(), dir_fd);
        if nvlist_send(stream.as_raw_fd(), guard.0) < 0 {
            return Err(std::io::Error::last_os_error()).context("nvlist_send checkpoint request");
        }
    }

    Ok(())
}

#[cfg(not(target_os = "freebsd"))]
fn checkpoint_vm(_vm_id: &str, _snapshot_path: &Path) -> Result<()> {
    bail!("checkpoint ipc is only supported on FreeBSD hosts")
}

async fn wait_for_snapshot_files(snapshot_path: &Path) -> Result<()> {
    let kern_path = snapshot_path.with_file_name(format!(
        "{}.kern",
        snapshot_path
            .file_name()
            .and_then(|name| name.to_str())
            .context("snapshot path missing file name")?
    ));
    let meta_path = snapshot_path.with_file_name(format!(
        "{}.meta",
        snapshot_path
            .file_name()
            .and_then(|name| name.to_str())
            .context("snapshot path missing file name")?
    ));

    for _ in 0..300 {
        if snapshot_outputs_ready(snapshot_path, &kern_path, &meta_path)? {
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }

    bail!(
        "snapshot outputs not observed: {}, {}, {}",
        snapshot_path.display(),
        kern_path.display(),
        meta_path.display()
    )
}

fn snapshot_outputs_ready(
    snapshot_path: &Path,
    kern_path: &Path,
    meta_path: &Path,
) -> Result<bool> {
    if !snapshot_path.is_file() || !kern_path.is_file() || !meta_path.is_file() {
        return Ok(false);
    }

    let mem = std::fs::metadata(snapshot_path)
        .with_context(|| format!("stat {}", snapshot_path.display()))?;
    let kern =
        std::fs::metadata(kern_path).with_context(|| format!("stat {}", kern_path.display()))?;
    let meta =
        std::fs::metadata(meta_path).with_context(|| format!("stat {}", meta_path.display()))?;

    Ok(mem.len() > 0 && kern.len() > 0 && meta.len() > 0)
}

#[cfg(target_os = "freebsd")]
struct NvlistGuard(*mut Nvlist);

#[cfg(target_os = "freebsd")]
impl Drop for NvlistGuard {
    fn drop(&mut self) {
        unsafe {
            nvlist_destroy(self.0);
        }
    }
}

#[cfg(target_os = "freebsd")]
#[repr(C)]
struct Nvlist {
    _private: [u8; 0],
}

#[cfg(target_os = "freebsd")]
#[link(name = "nv")]
unsafe extern "C" {
    #[link_name = "FreeBSD_nvlist_create"]
    fn nvlist_create(flags: libc::c_int) -> *mut Nvlist;
    #[link_name = "FreeBSD_nvlist_destroy"]
    fn nvlist_destroy(nvl: *mut Nvlist);
    #[link_name = "FreeBSD_nvlist_add_string"]
    fn nvlist_add_string(nvl: *mut Nvlist, name: *const libc::c_char, value: *const libc::c_char);
    #[link_name = "FreeBSD_nvlist_add_bool"]
    fn nvlist_add_bool(nvl: *mut Nvlist, name: *const libc::c_char, value: bool);
    #[link_name = "FreeBSD_nvlist_move_descriptor"]
    fn nvlist_move_descriptor(nvl: *mut Nvlist, name: *const libc::c_char, value: libc::c_int);
    #[link_name = "FreeBSD_nvlist_send"]
    fn nvlist_send(sock: libc::c_int, nvl: *const Nvlist) -> libc::c_int;
}

async fn prepare_runtime(
    config: &Config,
    session: &DirectorSession,
) -> Result<(String, String, String)> {
    let (tx, _rx) = mpsc::channel::<ServerMessage>(8);
    let job = PendingJob {
        test_id: format!("director-{}", session.session_id),
        workspace: session.workspace.clone(),
        runs: 1,
        fail_fast_on_divergence: false,
        max_branches: config.test.max_branches.clone(),
        seed: "0".to_string(),
        verbose: false,
        timeout: config.test.timeout,
        queued_at: Utc::now(),
        response_tx: tx,
        cancel_notify: Arc::new(Notify::new()),
    };
    let runner = JobRunner::new(config, &job);
    let (workspace_path, build_path, module_path) = runner.prepare_runtime(&job.response_tx).await;
    Ok((workspace_path?, build_path?, module_path?))
}

async fn spawn_bhyve(
    config: &Config,
    session: &DirectorSession,
    build_path: &str,
    boot_source: &DirectorBootSource,
    control_path: &str,
) -> Result<tokio::process::Child> {
    let workspace_path = format!("{}/{}", config.server.base_path, session.workspace);
    let job_dir = crate::runner::job_dir(&format!("director-{}", session.session_id));
    let workspace_cfg_path = PathBuf::from(format!("{}/src/.dhv.toml", workspace_path));
    let workspace_cfg = Config::load(&workspace_cfg_path).ok();
    let test_cfg = workspace_cfg
        .as_ref()
        .map(|c| &c.test)
        .unwrap_or(&config.test);
    let bhyve_bin = {
        let workspace_bin = format!("{}/{}", build_path, config.build.binary);
        if Path::new(&workspace_bin).exists() {
            workspace_bin
        } else {
            config.build.binary.clone()
        }
    };
    let cmdline_base = test_cfg.cmdline.as_deref().unwrap_or(DEFAULT_CMDLINE);
    let cmdline = format!("{} dhyve.director=1", cmdline_base);

    let mut bhyve_args: Vec<String> = vec!["-A".into(), "-H".into()];

    // Set director config options early so they are available when
    // devices (e.g. com1,det) are initialized.
    bhyve_args.extend([
        "-o".into(),
        "dhyve.director.enabled=true".into(),
        "-o".into(),
        format!("dhyve.director.control={}", control_path),
        "-o".into(),
        format!("dhyve.director.uart_log={}/uart.log", job_dir),
    ]);

    if let Some(ref pattern) = session.heuristic_ready_pattern {
        bhyve_args.extend([
            "-o".into(),
            format!("dhyve.director.heuristic_ready_pattern={}", pattern),
        ]);
    }
    if let Some(ref pattern) = session.log_stop_pattern {
        bhyve_args.extend([
            "-o".into(),
            format!("dhyve.director.log_stop_pattern={}", pattern),
        ]);
    }

    match boot_source {
        DirectorBootSource::Artifact(artifact) => {
            let mode = &artifact.guest_mode;
            let vmlinuz = artifact.kernel.clone();
            let initramfs = artifact.initramfs.clone();
            let base_image = artifact.base_image.clone();
            let test_image_path = artifact.test_image.clone();
            let has_initramfs = initramfs
                .as_deref()
                .map(Path::new)
                .is_some_and(Path::exists);
            let has_test_image = *mode == GuestMode::Alpine
                && test_image_path
                    .as_deref()
                    .map(Path::new)
                    .is_some_and(Path::exists);

            if !Path::new(&vmlinuz).exists() {
                bail!("director kernel image not found: {}", vmlinuz);
            }
            if *mode == GuestMode::Alpine
                && !base_image
                    .as_deref()
                    .map(Path::new)
                    .is_some_and(Path::exists)
            {
                bail!(
                    "director base image not found for artifact {}",
                    artifact.artifact_id
                );
            }

            bhyve_args.extend([
                "-c".into(),
                DIRECTOR_VM_CPUS.into(),
                "-m".into(),
                DIRECTOR_VM_MEM.into(),
            ]);

            match mode {
                GuestMode::Alpine => {
                    bhyve_args.extend([
                        "-o".into(),
                        format!(
                            "pmem.base_image={}",
                            base_image.as_deref().expect("validated alpine base image")
                        ),
                    ]);
                    if has_test_image {
                        bhyve_args.extend([
                            "-o".into(),
                            format!(
                                "pmem.test_image={}",
                                test_image_path
                                    .as_deref()
                                    .expect("validated alpine test image")
                            ),
                        ]);
                    }
                    bhyve_args.extend(["-s".into(), "4,virtio-rnd".into()]);
                }
                GuestMode::Bare => {}
            }

            bhyve_args.extend([
                "-s".into(),
                "31,lpc".into(),
                "-l".into(),
                "com1,det".into(),
                "-o".into(),
                format!("dhyve.log_mask={}", DIRECTOR_LOG_MASK),
                "-o".into(),
                format!("linux.kernel={}", vmlinuz),
            ]);
            if has_initramfs {
                bhyve_args.extend([
                    "-o".into(),
                    format!(
                        "linux.initrd={}",
                        initramfs.as_deref().expect("validated initramfs path")
                    ),
                ]);
            }
            bhyve_args.extend(["-o".into(), format!("linux.cmdline={}", cmdline)]);
        }
        DirectorBootSource::Snapshot { snapshot, artifact } => {
            let mode = &artifact.guest_mode;
            let vmlinuz = artifact.kernel.clone();
            let initramfs = artifact.initramfs.clone();
            let base_image = artifact.base_image.clone();
            let test_image_path = artifact.test_image.clone();
            let has_initramfs = initramfs
                .as_deref()
                .map(Path::new)
                .is_some_and(Path::exists);
            let has_test_image = *mode == GuestMode::Alpine
                && test_image_path
                    .as_deref()
                    .map(Path::new)
                    .is_some_and(Path::exists);

            if !Path::new(&snapshot.path).is_file() {
                bail!("director snapshot image not found: {}", snapshot.path);
            }
            for suffix in [".kern", ".meta"] {
                let sidecar = format!("{}{}", snapshot.path, suffix);
                if !Path::new(&sidecar).is_file() {
                    bail!("director snapshot sidecar not found: {}", sidecar);
                }
            }

            if !Path::new(&vmlinuz).exists() {
                bail!("director kernel image not found: {}", vmlinuz);
            }
            if *mode == GuestMode::Alpine
                && !base_image
                    .as_deref()
                    .map(Path::new)
                    .is_some_and(Path::exists)
            {
                bail!(
                    "director base image not found for artifact {}",
                    artifact.artifact_id
                );
            }

            bhyve_args.extend([
                "-c".into(),
                DIRECTOR_VM_CPUS.into(),
                "-m".into(),
                DIRECTOR_VM_MEM.into(),
            ]);

            match mode {
                GuestMode::Alpine => {
                    bhyve_args.extend([
                        "-o".into(),
                        format!(
                            "pmem.base_image={}",
                            base_image.as_deref().expect("validated alpine base image")
                        ),
                    ]);
                    if has_test_image {
                        bhyve_args.extend([
                            "-o".into(),
                            format!(
                                "pmem.test_image={}",
                                test_image_path
                                    .as_deref()
                                    .expect("validated alpine test image")
                            ),
                        ]);
                    }
                    bhyve_args.extend(["-s".into(), "4,virtio-rnd".into()]);
                }
                GuestMode::Bare => {}
            }

            bhyve_args.extend(["-r".into(), snapshot.path.clone()]);
            if let Some(stop) = &snapshot.stop {
                let stop_kind = match stop.kind {
                    DirectorEventKind::Ready => "ready",
                    DirectorEventKind::Stopped => "stopped",
                    _ => unreachable!("invalid snapshot stop kind"),
                };
                bhyve_args.extend([
                    "-o".into(),
                    format!("dhyve.director.restore.kind={}", stop_kind),
                    "-o".into(),
                    format!("dhyve.director.restore.stop_seq={}", stop.stop_seq),
                    "-o".into(),
                    format!("dhyve.director.restore.branch_count={}", stop.branch_count),
                    "-o".into(),
                    format!("dhyve.director.restore.vtime_ns={}", stop.vtime_ns),
                    "-o".into(),
                    format!("dhyve.director.restore.probe_id={}", stop.probe_id),
                    "-o".into(),
                    format!(
                        "dhyve.director.restore.probe_arg0={}",
                        stop.probe_arg0.unwrap_or(0)
                    ),
                    "-o".into(),
                    format!("dhyve.director.restore.vcpu_id={}", stop.vcpu_id),
                ]);
            }
            bhyve_args.extend([
                "-s".into(),
                "31,lpc".into(),
                "-l".into(),
                "com1,det".into(),
                "-o".into(),
                format!("dhyve.log_mask={}", DIRECTOR_LOG_MASK),
                "-o".into(),
                format!("linux.kernel={}", vmlinuz),
            ]);
            if has_initramfs {
                bhyve_args.extend([
                    "-o".into(),
                    format!(
                        "linux.initrd={}",
                        initramfs.as_deref().expect("validated initramfs path")
                    ),
                ]);
            }
            bhyve_args.extend(["-o".into(), format!("linux.cmdline={}", cmdline)]);
        }
    }

    bhyve_args.extend([
        "-o".into(),
        format!("uuid={}", DIRECTOR_GUEST_UUID),
        session.vm_id.clone(),
    ]);

    let _ = Command::new("bhyvectl")
        .args(["--destroy", &format!("--vm={}", session.vm_id)])
        .output()
        .await;

    std::fs::create_dir_all(&job_dir)
        .with_context(|| format!("creating director job dir {}", job_dir))?;
    let stdout_path = format!("{}/bhyve.stdout.log", job_dir);
    let stderr_path = format!("{}/bhyve.stderr.log", job_dir);
    let stdout =
        std::fs::File::create(&stdout_path).with_context(|| format!("creating {}", stdout_path))?;
    let stderr =
        std::fs::File::create(&stderr_path).with_context(|| format!("creating {}", stderr_path))?;

    let bhyve_cmd = std::iter::once(bhyve_bin.as_str())
        .chain(bhyve_args.iter().map(|s| s.as_str()))
        .collect::<Vec<_>>()
        .join(" ");
    tracing::info!("spawning director bhyve: {}", bhyve_cmd);

    Command::new(&bhyve_bin)
        .args(&bhyve_args)
        .stdout(std::process::Stdio::from(stdout))
        .stderr(std::process::Stdio::from(stderr))
        .env_clear()
        .env("LD_LIBRARY_PATH", build_path)
        .env(
            "PATH",
            format!("{}:/usr/local/bin:/usr/bin:/bin", build_path),
        )
        .spawn()
        .with_context(|| format!("spawning {}", bhyve_bin))
}

async fn send_command(
    command_stream: &Arc<AsyncMutex<OwnedWriteHalf>>,
    msg_type: u16,
    stop_seq: u64,
    target_branch_count: Option<u64>,
    target_probe_id: Option<u64>,
) -> Result<()> {
    let mut stream = command_stream.lock().await;
    let msg = build_wire_msg(msg_type, stop_seq, target_branch_count, target_probe_id);
    stream
        .write_all(&msg)
        .await
        .context("writing director command")
}

fn build_wire_msg(
    msg_type: u16,
    stop_seq: u64,
    target_branch_count: Option<u64>,
    target_probe_id: Option<u64>,
) -> [u8; DIRECTOR_WIRE_MSG_SIZE] {
    let mut buf = [0u8; DIRECTOR_WIRE_MSG_SIZE];
    buf[0..4].copy_from_slice(&DIRECTOR_RUNTIME_MAGIC.to_ne_bytes());
    buf[4..6].copy_from_slice(&DIRECTOR_RUNTIME_VERSION.to_ne_bytes());
    buf[6..8].copy_from_slice(&msg_type.to_ne_bytes());
    buf[8..16].copy_from_slice(&stop_seq.to_ne_bytes());
    buf[16..24].copy_from_slice(&target_branch_count.unwrap_or(0).to_ne_bytes());
    buf[32..40].copy_from_slice(&target_probe_id.unwrap_or(0).to_ne_bytes());
    buf
}

async fn read_wire_msg(stream: &mut tokio::net::unix::OwnedReadHalf) -> Result<DirectorWireMsg> {
    let mut buf = [0u8; DIRECTOR_WIRE_MSG_SIZE];
    stream
        .read_exact(&mut buf)
        .await
        .context("reading director event")?;

    let magic = u32::from_ne_bytes(buf[0..4].try_into().unwrap());
    let version = u16::from_ne_bytes(buf[4..6].try_into().unwrap());
    if magic != DIRECTOR_RUNTIME_MAGIC || version != DIRECTOR_RUNTIME_VERSION {
        bail!("director wire protocol mismatch");
    }

    Ok(DirectorWireMsg {
        msg_type: u16::from_ne_bytes(buf[6..8].try_into().unwrap()),
        stop_seq: u64::from_ne_bytes(buf[8..16].try_into().unwrap()),
        branch_count: u64::from_ne_bytes(buf[16..24].try_into().unwrap()),
        vtime_ns: u64::from_ne_bytes(buf[24..32].try_into().unwrap()),
        probe_id: u64::from_ne_bytes(buf[32..40].try_into().unwrap()),
        arg0: u64::from_ne_bytes(buf[40..48].try_into().unwrap()),
        arg1: u64::from_ne_bytes(buf[48..56].try_into().unwrap()),
        arg2: u64::from_ne_bytes(buf[56..64].try_into().unwrap()),
    })
}
